//! Bounded OpenAI SSE assembly. Partial text is progress, never a verified result.
use serde_json::{json, Value};
use std::{collections::BTreeMap, io::{BufRead, BufReader, Read}, sync::{atomic::{AtomicBool, Ordering}, mpsc::Sender}};

const TOTAL_LIMIT: usize = 16 * 1024 * 1024;
const LINE_LIMIT: usize = 256 * 1024;
const FRAME_LIMIT: usize = 1024 * 1024;

#[derive(Clone, Debug)]
pub enum Update { Start, Text(String) }

/// Keeps a possible key prefix until the next delta. The mask cannot contain a key character.
pub struct Redactor { key: String, pending: String, mask: char }
impl Redactor {
    pub fn new(key: &str) -> Self {
        let mask = (0x2588..=0x10ffff).filter_map(char::from_u32)
            .find(|c| !key.contains(*c)).unwrap_or('\u{fffd}');
        Self { key: key.into(), pending: String::new(), mask }
    }
    pub fn push(&mut self, text: &str) -> String {
        if self.key.is_empty() { return text.into(); }
        self.pending.push_str(text);
        let mut out = String::new();
        while let Some(at) = self.pending.find(&self.key) {
            out.push_str(&self.pending[..at]); out.push(self.mask);
            self.pending.drain(..at + self.key.len());
        }
        let max = self.pending.len().min(self.key.len().saturating_sub(1));
        let keep = (1..=max).rev().find(|&n| {
            self.pending.is_char_boundary(self.pending.len()-n)
                && self.key.starts_with(&self.pending[self.pending.len()-n..])
        }).unwrap_or(0);
        let cut = self.pending.len()-keep;
        out.push_str(&self.pending[..cut]); self.pending.drain(..cut);
        out
    }
    pub fn finish(&mut self) -> String { std::mem::take(&mut self.pending) }
}

/// Transport owns Start emission; this function emits redacted Text only.
pub fn read(response: impl Read, cancel: &AtomicBool, key: &str, output: Option<&Sender<Update>>) -> Result<Value, String> {
    let mut redactor = Redactor::new(key);
    let emit = |text: &str| -> Result<(), String> {
        if !text.is_empty() { if let Some(tx)=output { tx.send(Update::Text(text.into())).map_err(|_| "Получатель потока закрыт".to_string())?; } }
        Ok(())
    };
    let result = parse_sse(BufReader::new(response), cancel, |text| emit(&redactor.push(text)))?;
    emit(&redactor.finish())?;
    Ok(result)
}

#[derive(Default)]
struct Tool { id: String, name: String, arguments: String }
#[derive(Default)]
struct Assembly { content: String, tools: BTreeMap<usize, Tool>, finish: Option<String>, usage: Option<Value> }

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) { Err("Поток остановлен пользователем".into()) } else { Ok(()) }
}
fn bounded_line<R: BufRead>(reader: &mut R, total: &mut usize, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, String> {
    let mut line=Vec::new();
    loop {
        cancelled(cancel)?;
        let buf=reader.fill_buf().map_err(|_| "Ошибка чтения потока модели".to_string())?;
        if buf.is_empty() { return if line.is_empty() { Ok(None) } else { Err("Незавершенная строка SSE".into()) }; }
        let n=buf.iter().position(|b| *b==b'\n').map(|p|p+1).unwrap_or(buf.len());
        if n>LINE_LIMIT.saturating_sub(line.len()) || n>TOTAL_LIMIT.saturating_sub(*total) { return Err("Превышен лимит потока модели".into()); }
        let ended=buf[n-1]==b'\n';
        line.extend_from_slice(&buf[..n]); *total+=n; reader.consume(n);
        if ended { line.pop(); if line.last()==Some(&b'\r') {line.pop();} return Ok(Some(line)); }
    }
}

fn frame<F: FnMut(&str)->Result<(),String>>(data: &[u8], state: &mut Assembly, on_text: &mut F) -> Result<bool,String> {
    if data==b"[DONE]" {
        if state.finish.is_none() { return Err("SSE завершен без finish_reason".into()); }
        return Ok(true);
    }
    let event: Value=serde_json::from_slice(data).map_err(|_|"Некорректный JSON кадра SSE".to_string())?;
    if !event.is_object() || event.get("error").is_some() {return Err("Модель вернула ошибку SSE".into());}
    if let Some(usage)=event.get("usage").filter(|v|!v.is_null()) {state.usage=Some(usage.clone());}
    let choices=event.get("choices").and_then(Value::as_array).ok_or("В SSE отсутствует choices")?;
    let mut seen=false;
    for choice in choices {
        let index=choice.get("index").and_then(Value::as_u64).ok_or("Некорректный индекс choices SSE")?;
        if index!=0 {continue;}
        if seen || state.finish.is_some() {return Err("Повторный или поздний choice SSE".into());} seen=true;
        let delta=choice.get("delta").and_then(Value::as_object).ok_or("В SSE отсутствует delta")?;
        if let Some(role)=delta.get("role").filter(|v|!v.is_null()) {if role.as_str()!=Some("assistant") {return Err("Некорректная роль SSE".into());}}
        if let Some(text)=delta.get("content").filter(|v|!v.is_null()) {
            let text=text.as_str().ok_or("Некорректный content SSE")?;
            state.content.push_str(text); if state.content.len()>TOTAL_LIMIT {return Err("Ответ превышает лимит".into());}
            on_text(text)?;
        }
        // reasoning/reasoning_content are deliberately ignored, never emitted or returned.
        if let Some(calls)=delta.get("tool_calls").filter(|v|!v.is_null()) {
            for call in calls.as_array().ok_or("Некорректные tool_calls SSE")? {
                let i=call.get("index").and_then(Value::as_u64).filter(|i|*i<64).ok_or("Некорректный индекс инструмента SSE")? as usize;
                let tool=state.tools.entry(i).or_default();
                if let Some(id)=call.get("id").filter(|v|!v.is_null()) {
                    let id=id.as_str().filter(|s|!s.is_empty()).ok_or("Некорректный id инструмента SSE")?;
                    if !tool.id.is_empty() && tool.id!=id {return Err("Изменился id инструмента SSE".into());} tool.id=id.into();
                }
                if let Some(kind)=call.get("type").filter(|v|!v.is_null()) {if kind.as_str()!=Some("function") {return Err("Неподдерживаемый тип инструмента SSE".into());}}
                if let Some(function)=call.get("function").filter(|v|!v.is_null()) {
                    let function=function.as_object().ok_or("Некорректная функция SSE")?;
                    if let Some(name)=function.get("name").filter(|v|!v.is_null()) {tool.name.push_str(name.as_str().ok_or("Некорректное имя функции SSE")?);}
                    if let Some(args)=function.get("arguments").filter(|v|!v.is_null()) {tool.arguments.push_str(args.as_str().ok_or("Некорректные аргументы SSE")?);}
                }
            }
        }
        if let Some(finish)=choice.get("finish_reason").filter(|v|!v.is_null()) {
            let finish=finish.as_str().filter(|f|matches!(*f,"stop"|"length"|"tool_calls"|"content_filter")).ok_or("Некорректный finish_reason SSE")?;
            state.finish=Some(finish.into());
        }
    }
    Ok(false)
}

/// Progress callbacks may already have run on error; callers must not commit partial results.
pub fn parse_sse<R: BufRead, F: FnMut(&str)->Result<(),String>>(mut reader:R, cancel:&AtomicBool, mut on_text:F)->Result<Value,String> {
    let mut state=Assembly::default(); let mut total=0; let mut data=Vec::new();
    loop {
        let line=bounded_line(&mut reader,&mut total,cancel)?.ok_or("Поток SSE оборван до [DONE]")?;
        cancelled(cancel)?;
        // Validate even ignored fields/comments as UTF-8. read buffering handles split codepoints.
        std::str::from_utf8(&line).map_err(|_|"Некорректный UTF-8 SSE".to_string())?;
        if line.is_empty() {
            if data.is_empty() {continue;}
            if frame(&data,&mut state,&mut on_text)? {break;}
            data.clear(); continue;
        }
        if line.starts_with(b":") {continue;}
        let (field,value)=match line.iter().position(|b|*b==b':') {Some(i)=>(&line[..i],&line[i+1..]),None=>(line.as_slice(),&b""[..])};
        if field!=b"data" {continue;}
        let value=value.strip_prefix(b" ").unwrap_or(value);
        let addition=value.len()+usize::from(!data.is_empty());
        if addition>FRAME_LIMIT.saturating_sub(data.len()) {return Err("Кадр SSE превышает лимит".into());}
        if !data.is_empty() {data.push(b'\n');} data.extend_from_slice(value);
    }
    cancelled(cancel)?;
    let finish=state.finish.ok_or("Нет terminal finish SSE")?;
    if finish=="tool_calls" && state.tools.is_empty() {return Err("Пустые tool_calls SSE".into());}
    if !state.tools.is_empty() && finish!="tool_calls" {return Err("Незавершенный вызов инструмента SSE".into());}
    let mut calls=Vec::new(); let mut ids=std::collections::BTreeSet::new();
    for (expected,(index,tool)) in state.tools.into_iter().enumerate() {
        if index!=expected || tool.id.is_empty() || tool.name.is_empty() || !ids.insert(tool.id.clone()) {return Err("Неполный вызов инструмента SSE".into());}
        let arguments:Value=serde_json::from_str(&tool.arguments).map_err(|_|"Неполные аргументы инструмента SSE".to_string())?;
        if !arguments.is_object() {return Err("Аргументы инструмента SSE должны быть объектом".into());}
        calls.push(json!({"id":tool.id,"type":"function","function":{"name":tool.name,"arguments":tool.arguments}}));
    }
    let mut message=json!({"role":"assistant","content":state.content});
    if !calls.is_empty() {message["tool_calls"]=json!(calls);}
    let mut result=json!({"choices":[{"index":0,"message":message,"finish_reason":finish}]});
    if let Some(usage)=state.usage {result["usage"]=usage;}
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor,Read};
    fn event(delta:Value,finish:Value)->String {format!("data: {}\n\n",json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]}))}
    fn run(s:&str)->Result<Value,String> {parse_sse(Cursor::new(s.as_bytes()),&AtomicBool::new(false), |_|Ok(()))}
    #[test] fn early_text_before_terminal_frame_and_reasoning_never_visible() {
        let first=event(json!({"content":"early","reasoning_content":"HIDDEN"}),Value::Null);
        let finish=event(json!({}),json!("stop"));
        let text=format!("{first}{finish}data: [DONE]\n\n");
        struct Gated { chunks:std::collections::VecDeque<Vec<u8>>, at:usize, callback:std::rc::Rc<std::cell::Cell<bool>> }
        impl Read for Gated {fn read(&mut self,b:&mut[u8])->std::io::Result<usize>{ if self.chunks.is_empty(){return Ok(0);} if self.at==0 && self.chunks.len()==1 {assert!(self.callback.get());} let c=self.chunks.front().unwrap();let n=b.len().min(c.len()-self.at);b[..n].copy_from_slice(&c[self.at..self.at+n]);self.at+=n;if self.at==c.len(){self.chunks.pop_front();self.at=0;}Ok(n)}}
        let flag=std::rc::Rc::new(std::cell::Cell::new(false));let mut got=String::new();
        let reader=Gated{chunks:vec![first.as_bytes().to_vec(),text.as_bytes()[first.len()..].to_vec()].into(),at:0,callback:flag.clone()};
        let r=parse_sse(BufReader::new(reader),&AtomicBool::new(false),|s|{got.push_str(s);flag.set(true);Ok(())}).unwrap();
        assert_eq!(got,"early");assert_eq!(r["choices"][0]["message"]["content"],"early");assert!(!r.to_string().contains("HIDDEN"));
    }
    #[test] fn fragmented_utf8_comments_crlf_multiline() {
        struct Bytes(Cursor<Vec<u8>>);impl Read for Bytes{fn read(&mut self,b:&mut[u8])->std::io::Result<usize>{self.0.read(&mut b[..1])}}
        let s=format!(":comment\r\nevent: message\r\ndata: {{\"choices\":\r\ndata: [{{\"index\":0,\"delta\":{{\"content\":\"Привет😀\"}},\"finish_reason\":\"stop\"}}]}}\r\n\r\ndata: [DONE]\r\n\r\n");
        let r=parse_sse(BufReader::new(Bytes(Cursor::new(s.into_bytes()))),&AtomicBool::new(false), |_|Ok(())).unwrap();assert_eq!(r["choices"][0]["message"]["content"],"Привет😀");
    }
    #[test] fn interleaved_calls_assembled_only_at_done() {
        let mut s=event(json!({"tool_calls":[{"index":1,"id":"b","type":"function","function":{"name":"sec","arguments":"{\"x\":"}},{"index":0,"id":"a","function":{"name":"fir","arguments":"{"}}]}),Value::Null);
        s+=&event(json!({"tool_calls":[{"index":0,"function":{"name":"st","arguments":"}"}},{"index":1,"function":{"name":"ond","arguments":"2}"}}]}),json!("tool_calls"));s+="data: [DONE]\n\n";
        let r=run(&s).unwrap();let c=&r["choices"][0]["message"]["tool_calls"];assert_eq!(c[0]["function"]["name"],"first");assert_eq!(c[1]["function"]["arguments"],"{\"x\":2}");
    }
    #[test] fn incomplete_malformed_and_oversized_never_return_verified_value() {
        assert!(run(&event(json!({"content":"partial"}),Value::Null)).is_err());
        assert!(run("data: [DONE]\n\n").is_err());assert!(run("data: nope\n\n").is_err());
        assert!(run(&format!("data: {}\n\n","x".repeat(LINE_LIMIT))).is_err());
        assert!(run(&(event(json!({}),json!("stop"))+"data: [DONE]\n")).is_err());
        let cancelled_flag=AtomicBool::new(true);assert!(parse_sse(Cursor::new(b""),&cancelled_flag, |_|Ok(())).is_err());
    }
    #[test] fn redactor_holds_key_fragments_and_handles_unicode() {
        for key in ["sk-secret-123","A","[REDACTED]","секрет"] {
            let input=format!("before {key} after");let mut redactor=Redactor::new(key);let mut out=String::new();
            for ch in input.chars(){out+=&redactor.push(&ch.to_string());assert!(!out.contains(key));}out+=&redactor.finish();assert!(!out.contains(key));assert!(out.starts_with("before "));
        }
    }
    #[test] fn frame_total_and_invalid_utf8_limits() {
        let frame=format!("{}\n",format!("data: {}\n","x".repeat(128*1024)).repeat(9));
        assert!(run(&frame).unwrap_err().contains("Кадр SSE"));
        let comments=format!(":{}\n","x".repeat(1024)).repeat(TOTAL_LIMIT/1024+1);
        assert!(run(&comments).unwrap_err().contains("лимит"));
        assert!(parse_sse(Cursor::new(vec![b':',0xff,b'\n']),&AtomicBool::new(false), |_|Ok(())).is_err());
    }
    #[test] fn incomplete_tool_arguments_and_ambiguous_finish_rejected() {
        let call=json!({"tool_calls":[{"index":0,"id":"a","function":{"name":"audit","arguments":"{"}}]});
        assert!(run(&(event(call.clone(),json!("tool_calls"))+"data: [DONE]\n\n")).is_err());
        assert!(run(&(event(call,json!("length"))+"data: [DONE]\n\n")).is_err());
        assert!(run(&(event(json!({}),json!("tool_calls"))+"data: [DONE]\n\n")).is_err());
    }
    #[test] fn other_choices_ignored_usage_preserved_and_callback_failure_propagates() {
        let mut s=format!("data: {}\n\n",json!({"choices":[{"index":1,"delta":{"content":"OTHER"},"finish_reason":"stop"}]}));
        s+=&event(json!({"content":"kept"}),json!("stop"));
        s+="data: {\"choices\":[],\"usage\":{\"completion_tokens\":1}}\n\ndata: [DONE]\n\n";
        let result=run(&s).unwrap();assert_eq!(result["choices"][0]["message"]["content"],"kept");assert_eq!(result["usage"]["completion_tokens"],1);
        let error=parse_sse(Cursor::new(s.as_bytes()),&AtomicBool::new(false), |_|Err("sink closed".into()));
        assert_eq!(error.unwrap_err(),"sink closed");
    }
}
