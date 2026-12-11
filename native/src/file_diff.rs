//! Independently implemented bounded line diff. File text is data, never executed.
//! Myers search is capped; a linear prefix/suffix replacement is used beyond its budget.
use std::fmt;

pub const MAX_INPUT_BYTES: usize = 256 * 1024;
pub const MAX_LINES: usize = 4000;
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_OUTPUT_ROWS: usize = 600;
const MAX_DISTANCE: usize = 256;
const WORK_BUDGET: usize = 2_000_000;
const CONTEXT: usize = 3;
const NOTICE: &str = "\n[Предпросмотр diff сокращен: достигнут предел вывода.]\n";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    pub changed: bool,
    pub truncated: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffError { InputTooLarge, TooManyLines }
impl fmt::Display for DiffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InputTooLarge => "Для diff допускается не более 256 КиБ в каждой версии файла",
            Self::TooManyLines => "Для diff допускается не более 4000 строк в каждой версии файла",
        })
    }
}
impl std::error::Error for DiffError {}

#[derive(Clone, Copy)]
enum Row<'a> { Same(&'a str), Delete(&'a str), Insert(&'a str) }
impl Row<'_> {
    fn changed(self) -> bool { !matches!(self, Self::Same(_)) }
    fn old(self) -> usize { usize::from(!matches!(self, Self::Insert(_))) }
    fn new(self) -> usize { usize::from(!matches!(self, Self::Delete(_))) }
}

fn lines(text: &str) -> Result<Vec<&str>, DiffError> {
    if text.is_empty() { return Ok(Vec::new()); }
    let rows: Vec<_> = text.split_terminator('\n').take(MAX_LINES + 1).collect();
    if rows.len() > MAX_LINES { Err(DiffError::TooManyLines) } else { Ok(rows) }
}

fn myers<'a>(old: &[&'a str], new: &[&'a str]) -> Option<Vec<Row<'a>>> {
    let (n, m) = (old.len() as isize, new.len() as isize);
    let offset = MAX_DISTANCE as isize + 1;
    let at = |k: isize| (offset + k) as usize;
    let mut v = vec![-1isize; 2 * MAX_DISTANCE + 3];
    v[at(1)] = 0;
    let mut trace = Vec::new();
    let mut work = 0usize;
    for d in 0..=MAX_DISTANCE.min(old.len() + new.len()) {
        trace.push(v.clone());
        let depth = d as isize;
        for k in (-depth..=depth).step_by(2) {
            work = work.saturating_add(1);
            if work > WORK_BUDGET { return None; }
            let mut x = if k == -depth || (k != depth && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else { v[at(k - 1)] + 1 };
            let mut y = x - k;
            while x < n && y < m {
                if x < 0 || y < 0 { return None; }
                let (a, b) = (old[x as usize], new[y as usize]);
                work = work.saturating_add(a.len().min(b.len()) + 1);
                if work > WORK_BUDGET { return None; }
                if a != b { break; }
                x += 1; y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                let mut out = Vec::new();
                let (mut x, mut y) = (n, m);
                for depth in (0..=d).rev() {
                    let v = &trace[depth];
                    let k = x - y;
                    let bound = depth as isize;
                    let previous = if k == -bound || (k != bound && v[at(k - 1)] < v[at(k + 1)]) { k + 1 } else { k - 1 };
                    let px = v[at(previous)];
                    let py = px - previous;
                    while x > px && y > py {
                        out.push(Row::Same(old[(x - 1) as usize])); x -= 1; y -= 1;
                    }
                    if depth == 0 { break; }
                    if x == px { out.push(Row::Insert(new[(y - 1) as usize])); y -= 1; }
                    else { out.push(Row::Delete(old[(x - 1) as usize])); x -= 1; }
                }
                out.reverse(); return Some(out);
            }
        }
    }
    None
}

struct Output { text: String, rows: usize, truncated: bool }
impl Output {
    fn push(&mut self, line: &str) -> bool {
        if self.truncated { return false; }
        if self.rows >= MAX_OUTPUT_ROWS || line.len() + 1 > (MAX_OUTPUT_BYTES - NOTICE.len()).saturating_sub(self.text.len()) {
            self.truncated = true; return false;
        }
        self.text.push_str(line); self.text.push('\n'); self.rows += 1; true
    }
}

pub fn preview(saved: &str, edited: &str) -> Result<Preview, DiffError> {
    if saved.len() > MAX_INPUT_BYTES || edited.len() > MAX_INPUT_BYTES { return Err(DiffError::InputTooLarge); }
    // CRLF is normalized for line matching only; formatting changes are reported separately.
    let a = saved.replace("\r\n", "\n");
    let b = edited.replace("\r\n", "\n");
    let old = lines(&a)?; let new = lines(&b)?;
    if saved == edited { return Ok(Preview { text: "Изменений нет.\n".into(), changed: false, truncated: false }); }
    let mut prefix = 0;
    while prefix < old.len().min(new.len()) && old[prefix] == new[prefix] { prefix += 1; }
    let mut suffix = 0;
    while suffix < old.len().min(new.len()) - prefix && old[old.len()-1-suffix] == new[new.len()-1-suffix] { suffix += 1; }
    let am = &old[prefix..old.len()-suffix]; let bm = &new[prefix..new.len()-suffix];
    let (middle, coarse) = match myers(am, bm) {
        Some(rows) => (rows, false),
        None => (am.iter().copied().map(Row::Delete).chain(bm.iter().copied().map(Row::Insert)).collect(), true),
    };
    let mut rows: Vec<_> = old[..prefix].iter().copied().map(Row::Same).collect();
    rows.extend(middle);
    rows.extend(old[old.len()-suffix..].iter().copied().map(Row::Same));
    let mut output = Output { text: String::new(), rows: 0, truncated: false };
    output.push("--- saved"); output.push("+++ edited");
    if coarse { output.push("[Упрощенный diff: сокращен поиск совпадений; измененный участок показан как замена целиком.]"); }
    let endings_changed = (saved.contains("\r\n") || edited.contains("\r\n"))
        && saved.split_inclusive('\n').map(|s| s.ends_with("\r\n"))
            .ne(edited.split_inclusive('\n').map(|s| s.ends_with("\r\n")));
    if endings_changed {
        output.push("\\ Изменены переводы строк CRLF/LF; содержимое строк сравнивается без CRLF.");
    }
    if saved.ends_with('\n') != edited.ends_with('\n') {
        output.push(if edited.ends_with('\n') { "\\ Добавлен завершающий перевод строки." } else { "\\ Удален завершающий перевод строки." });
    }
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if !row.changed() { continue; }
        let (start, end) = (i.saturating_sub(CONTEXT), (i + 1 + CONTEXT).min(rows.len()));
        if let Some(last) = hunks.last_mut().filter(|last| start <= last.1) { last.1 = last.1.max(end); }
        else { hunks.push((start, end)); }
    }
    let mut old_counts = vec![0]; let mut new_counts = vec![0];
    for row in &rows {
        old_counts.push(old_counts.last().copied().unwrap() + row.old());
        new_counts.push(new_counts.last().copied().unwrap() + row.new());
    }
    for (start, end) in hunks {
        let (oc, nc) = (old_counts[end]-old_counts[start], new_counts[end]-new_counts[start]);
        let os = old_counts[start] + usize::from(oc > 0);
        let ns = new_counts[start] + usize::from(nc > 0);
        if !output.push(&format!("@@ -{os},{oc} +{ns},{nc} @@")) { break; }
        for row in &rows[start..end] {
            let (sign, text) = match row { Row::Same(s) => (' ', *s), Row::Delete(s) => ('-', *s), Row::Insert(s) => ('+', *s) };
            if !output.push(&format!("{sign}{text}")) { break; }
        }
        if output.truncated { break; }
    }
    if output.truncated { output.text.push_str(NOTICE); }
    Ok(Preview { text: output.text, changed: true, truncated: output.truncated })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn unchanged_and_empty() {
        for s in ["", "hello\n", "Привет\r\n"] { let p=preview(s,s).unwrap();assert!(!p.changed);assert!(!p.truncated); }
    }
    #[test] fn insertion_deletion_replacement_and_unicode() {
        let p=preview("a\nc\n","a\nb\nc\n").unwrap();assert!(p.text.contains("+b\n"));assert!(!p.text.contains("-a\n"));
        let p=preview("a\nb\nc\n","a\nc\n").unwrap();assert!(p.text.contains("-b\n"));
        let p=preview("alpha\nПривет😀\nend\n","alpha\n世界🌍\nend\n").unwrap();
        assert!(p.text.contains("-Привет😀\n"));assert!(p.text.contains("+世界🌍\n"));assert!(p.text.contains("@@ -1,3 +1,3 @@"));
    }
    #[test] fn empty_file_ranges_and_final_newline() {
        assert!(preview("","x\n").unwrap().text.contains("@@ -0,0 +1,1 @@"));
        assert!(preview("x\n","").unwrap().text.contains("@@ -1,1 +0,0 @@"));
        let p=preview("x","x\n").unwrap();assert!(p.changed);assert!(p.text.contains("Добавлен завершающий"));
        assert!(preview("x\n","x").unwrap().text.contains("Удален завершающий"));
    }
    #[test] fn crlf_only_and_content_changes() {
        let p=preview("a\r\nb\r\n","a\nb\n").unwrap();assert!(p.changed);assert!(p.text.contains("CRLF/LF"));assert!(!p.text.contains("-a\n"));
        assert!(preview("a\r\nb\r\n","a\r\nc\r\n").unwrap().text.contains("+c\n"));
    }
    #[test] fn separated_hunks_have_real_coordinates() {
        let old=(1..=30).map(|i|format!("line {i}\n")).collect::<String>();
        let new=old.replace("line 2\n","changed 2\n").replace("line 28\n","changed 28\n");
        let p=preview(&old,&new).unwrap();assert_eq!(p.text.matches("@@ -").count(),2);assert!(p.text.contains("@@ -25,6 +25,6 @@"));
    }
    #[test] fn input_line_limits_and_coarse_fallback() {
        assert_eq!(preview(&"x".repeat(MAX_INPUT_BYTES+1),"").unwrap_err(),DiffError::InputTooLarge);
        assert_eq!(preview(&"x\n".repeat(MAX_LINES+1),"").unwrap_err(),DiffError::TooManyLines);
        let p=preview(&"old\n".repeat(200),&"new\n".repeat(200)).unwrap();assert!(p.text.contains("Упрощенный diff"));assert!(p.text.contains("-old\n"));assert!(p.text.contains("+new\n"));
    }
    #[test] fn output_is_bounded_and_utf8_complete() {
        let p=preview(&"x\n".repeat(MAX_LINES),&"я\n".repeat(MAX_LINES)).unwrap();assert!(p.truncated);assert!(p.text.len()<=MAX_OUTPUT_BYTES);assert!(p.text.ends_with(NOTICE));
        let p=preview("",&"я".repeat(MAX_INPUT_BYTES/2)).unwrap();assert!(p.truncated);assert!(p.text.len()<=MAX_OUTPUT_BYTES);
    }
    #[test] fn repeated_lines_are_deterministic() {
        let a="a\nx\na\nx\nb\n";let b="a\na\ny\nb\n";
        assert_eq!(preview(a,b),preview(a,b));
    }
    #[test] fn short_sequences_reconstruct_both_versions() {
        let mut inputs=Vec::new();
        for len in 0..=4 { for bits in 0..(1usize<<len) {
            inputs.push((0..len).map(|i|if bits&(1<<i)==0 {"a"}else{"b"}).collect::<Vec<_>>());
        }}
        for old in &inputs { for new in &inputs {
            let rows=myers(old,new).unwrap();
            let reconstructed_old=rows.iter().filter_map(|r|match r {Row::Same(s)|Row::Delete(s)=>Some(*s),_=>None}).collect::<Vec<_>>();
            let reconstructed_new=rows.iter().filter_map(|r|match r {Row::Same(s)|Row::Insert(s)=>Some(*s),_=>None}).collect::<Vec<_>>();
            assert_eq!(&reconstructed_old,old);assert_eq!(&reconstructed_new,new);
        }}
        assert!(preview("a\r\nb\n","changed\nb\r\n").unwrap().text.contains("CRLF/LF"));
    }
}
