//! Bounded, read-only GGUF inspection. This does not load weights, execute a
//! template, certify model behaviour, or prove that an engine supports a model.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs::{self, File, OpenOptions}, io::{BufReader, Read}, path::Path};

pub const MAX_HEADER_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_STRING_BYTES: u64 = 1024 * 1024;
pub const MAX_METADATA: u64 = 16_384;
pub const MAX_ARRAY_ITEMS: u64 = 2_000_000;
pub const MAX_TENSORS: u64 = 100_000;
const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitInfo {
    pub index: Option<u64>,
    pub count: Option<u64>,
    pub total_tensors: Option<u64>,
    pub filename_indicates_split: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub path: String,
    pub bytes: u64,
    pub modified_unix_ms: Option<u64>,
    pub version: u32,
    pub tensor_count: u64,
    pub architecture: String,
    pub name: Option<String>,
    pub split: Option<SplitInfo>,
}
impl Selection {
    /// Only a split-file check. A true result is not engine compatibility.
    pub fn is_single_file(&self) -> bool {
        self.split.as_ref().is_none_or(|s| !s.filename_indicates_split && s.count == Some(1))
    }
}

/// A selection record, never an executable engine command or Docker template.
/// Deserialised records must be re-inspected before use. No method writes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalFileProfile {
    pub version: u32,
    pub selection: Selection,
}
impl LocalFileProfile {
    pub fn from_path(path: &Path) -> Result<Self, String> {
        Ok(Self { version: 1, selection: inspect(path)? })
    }
    /// Detects ordinary replacement or edits. This is not a cryptographic hash;
    /// an activation adapter must independently bind its prepared weights/hash.
    pub fn reinspect(&self) -> Result<Selection, String> {
        if self.version != 1 { return Err("Неподдерживаемая версия профиля GGUF".into()); }
        let current = inspect(Path::new(&self.selection.path))?;
        if current != self.selection { return Err("Выбранный GGUF изменился; выберите файл повторно".into()); }
        Ok(current)
    }
}

fn linked(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() { return true; }
    #[cfg(windows)]
    { use std::os::windows::fs::MetadataExt; if meta.file_attributes() & 0x400 != 0 { return true; } }
    false
}
fn no_links(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        let meta = fs::symlink_metadata(ancestor).map_err(|_| "Путь GGUF недоступен")?;
        if linked(&meta) { return Err("Ссылки и reparse points в пути GGUF запрещены".into()); }
    }
    Ok(())
}
fn modified(meta: &fs::Metadata) -> Option<u64> {
    meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis().try_into().ok()
}
fn open(path: &Path) -> Result<File, String> {
    let mut options = OpenOptions::new(); options.read(true);
    // Do not follow a final-component reparse point, or permit another Windows
    // handle to write/delete the selected file while this inspection is open.
    #[cfg(windows)]
    { use std::os::windows::fs::OpenOptionsExt; options.custom_flags(0x0020_0000).share_mode(1); }
    #[cfg(target_os = "linux")]
    { use std::os::unix::fs::OpenOptionsExt; options.custom_flags(0x0002_0000); }
    options.open(path).map_err(|_| "GGUF не удалось открыть только для чтения".into())
}

pub fn inspect(path: &Path) -> Result<Selection, String> {
    // Reject relative and explicit UNC/device paths. A drive letter alone does
    // not prove that Windows has not mapped that drive to a network share.
    if !path.is_absolute() { return Err("Нужен абсолютный путь к локальному GGUF".into()); }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) {
            return Err("Сетевые и device пути GGUF запрещены".into());
        }
        let raw = path.to_str().ok_or("Путь GGUF должен быть UTF-8")?;
        // A colon beyond the drive prefix can select an NTFS alternate stream.
        if raw.trim_start_matches(r"\\?\").get(2..).is_some_and(|s|s.contains(':')) {
            return Err("Альтернативные потоки GGUF запрещены".into());
        }
    }
    if path.extension().and_then(|v|v.to_str()).is_none_or(|s| !s.eq_ignore_ascii_case("gguf")) {
        return Err("Выберите файл с расширением .gguf".into());
    }
    no_links(path)?;
    let canonical = fs::canonicalize(path).map_err(|_| "Путь GGUF не разрешён")?;
    no_links(&canonical)?;
    let mut file = open(&canonical)?;
    let before = file.metadata().map_err(|_| "Нет метаданных GGUF")?;
    if !before.is_file() || linked(&before) || before.len() > MAX_FILE_BYTES {
        return Err("Нужен обычный GGUF размером не более 1 TiB".into());
    }
    let filename_split = split_filename(&canonical);
    // Keep the original file handle (and its Windows sharing restrictions)
    // alive through the post-read checks. Buffering avoids hundreds of thousands
    // of tiny host-bind reads for tokenizer metadata. Read-ahead can include at
    // most 64 KiB beyond the descriptors; no tensor payload is interpreted.
    let parsed = {
        let mut header = BufReader::with_capacity(64 * 1024, &mut file);
        parse(&mut header, before.len(), filename_split)?
    };
    no_links(&canonical)?;
    if fs::canonicalize(path).map_err(|_| "Путь GGUF изменился")? != canonical {
        return Err("Путь GGUF изменился во время проверки".into());
    }
    let after = fs::metadata(&canonical).map_err(|_| "GGUF изменился во время проверки")?;
    if before.len() != after.len() || modified(&before) != modified(&after) || linked(&after) || !after.is_file() {
        return Err("GGUF изменился во время проверки".into());
    }
    Ok(Selection { path: canonical.to_str().ok_or("Путь GGUF должен быть UTF-8")?.into(), bytes: before.len(),
        modified_unix_ms: modified(&before), version: parsed.version, tensor_count: parsed.tensors,
        architecture: parsed.architecture, name: parsed.name, split: parsed.split })
}

fn split_filename(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|v|v.to_str()) else { return false; };
    let Some((prefix, total)) = stem.rsplit_once("-of-") else { return false; };
    let Some((_, index)) = prefix.rsplit_once('-') else { return false; };
    index.len() == 5 && total.len() == 5 && index.bytes().all(|b|b.is_ascii_digit())
        && total.bytes().all(|b|b.is_ascii_digit()) && total.parse::<u64>().is_ok_and(|n|n > 1)
}

struct Parsed { version: u32, tensors: u64, architecture: String, name: Option<String>, split: Option<SplitInfo> }
struct Reader<R> { input: R, consumed: u64, size: u64 }
impl<R: Read> Reader<R> {
    fn bytes(&mut self, out: &mut [u8]) -> Result<(), String> {
        let end = self.consumed.checked_add(out.len() as u64).ok_or("Переполнение размера GGUF")?;
        if end > MAX_HEADER_BYTES || end > self.size { return Err("Заголовок GGUF усечён или превышает 64 MiB".into()); }
        self.input.read_exact(out).map_err(|_| "Заголовок GGUF усечён")?;
        self.consumed = end; Ok(())
    }
    fn u32(&mut self) -> Result<u32, String> { let mut b=[0;4]; self.bytes(&mut b)?; Ok(u32::from_le_bytes(b)) }
    fn u64(&mut self) -> Result<u64, String> { let mut b=[0;8]; self.bytes(&mut b)?; Ok(u64::from_le_bytes(b)) }
    fn string(&mut self, limit: u64) -> Result<String, String> {
        let length=self.u64()?;
        if length > limit || length > MAX_HEADER_BYTES-self.consumed || length > self.size-self.consumed {
            return Err("Строка GGUF слишком велика или усечена".into());
        }
        let mut b=vec![0;length as usize]; self.bytes(&mut b)?;
        String::from_utf8(b).map_err(|_| "Строка GGUF содержит неверный UTF-8".into())
    }
    fn skip(&mut self, length: u64) -> Result<(), String> {
        if length > MAX_HEADER_BYTES-self.consumed || length > self.size-self.consumed {
            return Err("Массив GGUF слишком велик или усечён".into());
        }
        let mut left=length; let mut buffer=[0;8192];
        while left > 0 { let count=left.min(buffer.len() as u64) as usize; self.bytes(&mut buffer[..count])?; left-=count as u64; }
        Ok(())
    }
    fn scalar(&mut self, kind: u32) -> Result<Option<u64>, String> {
        let width=match kind {0|1|7=>1,2|3=>2,4|5|6=>4,10|11|12=>8,_=>return Err("Неизвестный тип metadata GGUF".into())};
        let mut bytes=[0;8]; self.bytes(&mut bytes[..width])?;
        if kind==7 && bytes[0]>1 { return Err("Неверное bool metadata GGUF".into()); }
        let number=u64::from_le_bytes(bytes);
        Ok(match kind {0|2|4|10=>Some(number),1 if bytes[0]<128=>Some(number),3 if bytes[1]<128=>Some(number),5 if bytes[3]<128=>Some(number),11 if bytes[7]<128=>Some(number),_=>None})
    }
    fn array(&mut self) -> Result<(), String> {
        let kind=self.u32()?; let count=self.u64()?;
        if count>MAX_ARRAY_ITEMS { return Err("Слишком много элементов metadata GGUF".into()); }
        if kind==8 { for _ in 0..count { self.string(MAX_STRING_BYTES)?; } return Ok(()); }
        if kind==7 { for _ in 0..count { self.scalar(kind)?; } return Ok(()); }
        let width=match kind {0|1=>1,2|3=>2,4|5|6=>4,10|11|12=>8,_=>return Err("Вложенный или неизвестный массив GGUF запрещён".into())};
        self.skip(count.checked_mul(width).ok_or("Переполнение массива GGUF")?)
    }
}

fn parse<R: Read>(input: R, size: u64, filename_split: bool) -> Result<Parsed, String> {
    let mut r=Reader {input,consumed:0,size}; let mut magic=[0;4]; r.bytes(&mut magic)?;
    if &magic!=b"GGUF" { return Err("Файл не является little-endian GGUF".into()); }
    let version=r.u32()?;
    if !matches!(version,2|3) { return Err("Поддерживаются только GGUF v2/v3".into()); }
    let tensors=r.u64()?; let metadata=r.u64()?;
    if tensors==0 || tensors>MAX_TENSORS || metadata>MAX_METADATA { return Err("Количество тензоров или metadata GGUF вне лимитов".into()); }
    let mut keys=HashSet::new(); let mut architecture=None; let mut name=None; let mut alignment=32u64;
    let (mut index,mut count,mut total)=(None,None,None);
    for _ in 0..metadata {
        let key=r.string(1024)?;
        if key.is_empty() || key.chars().any(|c|c.is_control()) || !keys.insert(key.clone()) { return Err("Пустой, повторный или неверный ключ GGUF".into()); }
        let kind=r.u32()?;
        let numeric=if kind==8 {
            let value=r.string(MAX_STRING_BYTES)?;
            match key.as_str() {"general.architecture"=>architecture=Some(value),"general.name"=>name=Some(value),_=>()}; None
        } else if kind==9 {r.array()?; None} else {r.scalar(kind)?};
        match key.as_str() {
            "general.architecture"|"general.name" if kind!=8=>return Err("Неверный тип имени или архитектуры GGUF".into()),
            "general.alignment"=>alignment=numeric.ok_or("Неверное выравнивание GGUF")?,
            "split.no"=>index=Some(numeric.ok_or("Неверный индекс split GGUF")?),
            "split.count"=>count=Some(numeric.ok_or("Неверное число частей GGUF")?),
            "split.tensors.count"=>total=Some(numeric.ok_or("Неверное число split tensors GGUF")?),_=>()
        }
    }
    let architecture=architecture.ok_or("В GGUF отсутствует general.architecture")?;
    if architecture.is_empty() || architecture.len()>128 || !architecture.bytes().all(|b|b.is_ascii_alphanumeric()||b"_.-".contains(&b)) {
        return Err("Неверное имя архитектуры GGUF".into());
    }
    if name.as_ref().is_some_and(|s|s.len()>4096 || s.chars().any(|c|c.is_control())) { return Err("Неверное имя модели GGUF".into()); }
    if alignment==0 || alignment>65536 || !alignment.is_power_of_two() { return Err("Неверное выравнивание GGUF".into()); }
    if count==Some(0) || index.zip(count).is_some_and(|(i,c)|i>=c) || total.is_some_and(|n|n<tensors) {
        return Err("Несогласованные split metadata GGUF".into());
    }
    let split=if filename_split || index.is_some() || count.is_some() || total.is_some() {
        Some(SplitInfo { index,count,total_tensors:total,filename_indicates_split:filename_split })
    } else {None};
    let mut names=HashSet::new(); let mut extents=Vec::new();
    for _ in 0..tensors {
        let tensor_name=r.string(1024)?;
        if tensor_name.is_empty() || tensor_name.chars().any(|c|c.is_control()) || !names.insert(tensor_name) { return Err("Пустое, повторное или неверное имя тензора GGUF".into()); }
        let dimensions=r.u32()?;
        if !(1..=4).contains(&dimensions) { return Err("Неверная размерность тензора GGUF".into()); }
        let mut elements=1u64; let mut row=0;
        for dimension in 0..dimensions { let n=r.u64()?; if dimension==0 {row=n;} if n==0 {return Err("Пустой тензор GGUF".into());} elements=elements.checked_mul(n).ok_or("Переполнение формы тензора GGUF")?; }
        let tensor_type=r.u32()?;
        let (block,block_bytes)=tensor_layout(tensor_type).ok_or("Неподдерживаемый тип тензора GGUF; нужен обновлённый адаптер")?;
        if row%block!=0 { return Err("Строка тензора GGUF не кратна блоку квантования".into()); }
        let tensor_bytes=(elements/block).checked_mul(block_bytes).ok_or("Переполнение размера тензора GGUF")?;
        let offset=r.u64()?;
        if offset%alignment!=0 { return Err("Невыровненное смещение тензора GGUF".into()); }
        let end=offset.checked_add(tensor_bytes).ok_or("Переполнение смещения тензора GGUF")?;
        extents.push((offset,end));
    }
    let data_start=r.consumed.checked_add(alignment-1).ok_or("Переполнение GGUF")? & !(alignment-1);
    if data_start>=size || extents.iter().any(|(_,end)|*end>size-data_start) { return Err("Тензор GGUF вне файла".into()); }
    extents.sort_unstable();
    if extents.windows(2).any(|pair|pair[0].1>pair[1].0) { return Err("Данные тензоров GGUF пересекаются".into()); }
    // Payload bytes are never read. Structural extent validation is not a
    // checksum or a claim that the selected engine implements this architecture.
    Ok(Parsed {version,tensors,architecture,name,split})
}

fn tensor_layout(kind:u32)->Option<(u64,u64)> {
    // Serialized GGML block layouts. Removed/interleaved/new types deliberately
    // fail closed until reviewed; do not guess an unknown type's byte size.
    Some(match kind {
        0=>(1,4),1=>(1,2),2=>(32,18),3=>(32,20),6=>(32,22),7=>(32,24),
        8=>(32,34),9=>(32,36),10=>(256,84),11=>(256,110),12=>(256,144),
        13=>(256,176),14=>(256,210),15=>(256,292),16=>(256,66),17=>(256,74),
        18=>(256,98),19=>(256,50),20=>(32,18),21=>(256,110),22=>(256,82),
        23=>(256,136),24=>(1,1),25=>(1,2),26=>(1,4),27=>(1,8),28=>(1,8),
        29=>(256,56),30=>(1,2),_=>return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    fn string(out:&mut Vec<u8>,s:&str) { out.extend_from_slice(&(s.len() as u64).to_le_bytes());out.extend_from_slice(s.as_bytes()); }
    fn metadata(key:&str,kind:u32,value:&[u8])->Vec<u8> {let mut out=Vec::new();string(&mut out,key);out.extend_from_slice(&kind.to_le_bytes());out.extend_from_slice(value);out}
    fn text(s:&str)->Vec<u8> {let mut b=Vec::new();string(&mut b,s);b}
    fn fixture(version:u32,extra:Vec<Vec<u8>>)->Vec<u8> {
        let mut b=b"GGUF".to_vec();b.extend_from_slice(&version.to_le_bytes());b.extend_from_slice(&1u64.to_le_bytes());b.extend_from_slice(&(extra.len() as u64+1).to_le_bytes());
        b.extend(metadata("general.architecture",8,&text("qwen2")));for v in extra {b.extend(v);}
        string(&mut b,"weight");b.extend_from_slice(&1u32.to_le_bytes());b.extend_from_slice(&1u64.to_le_bytes());b.extend_from_slice(&0u32.to_le_bytes());b.extend_from_slice(&0u64.to_le_bytes());
        b.resize((b.len()+31)&!31,0);b.extend_from_slice(&[0;4]);b
    }
    fn parse_bytes(b:&[u8])->Result<Parsed,String> {parse(b,b.len() as u64,false)}
    #[test] fn versions_names_and_types() {
        for version in [2,3] {
            let mut fields=vec![metadata("general.name",8,&text("Модель 日本語"))];
            for kind in [0,1,2,3,4,5,6,7,10,11,12] {
                let width=match kind {0|1|7=>1,2|3=>2,4|5|6=>4,_=>8};
                fields.push(metadata(&format!("scalar.{kind}"),kind,&vec![0;width]));
                let mut values=kind.to_le_bytes().to_vec();values.extend_from_slice(&2u64.to_le_bytes());values.extend(vec![0;width*2]);
                fields.push(metadata(&format!("array.{kind}"),9,&values));
            }
            let mut array=8u32.to_le_bytes().to_vec();array.extend_from_slice(&2u64.to_le_bytes());array.extend(text("a"));array.extend(text("б"));fields.push(metadata("strings",9,&array));
            let parsed=parse_bytes(&fixture(version,fields)).unwrap();assert_eq!(parsed.version,version);assert_eq!(parsed.tensors,1);assert_eq!(parsed.architecture,"qwen2");assert_eq!(parsed.name.as_deref(),Some("Модель 日本語"));assert!(parsed.split.is_none());
        }
    }
    #[test] fn detects_split_and_rejects_bad_split() {
        let fields=vec![metadata("split.no",2,&0u16.to_le_bytes()),metadata("split.count",2,&2u16.to_le_bytes()),metadata("split.tensors.count",10,&8u64.to_le_bytes())];
        let s=parse_bytes(&fixture(3,fields)).unwrap().split.unwrap();assert_eq!(s.count,Some(2));assert_eq!(s.total_tensors,Some(8));
        assert!(split_filename(Path::new("model-00001-of-00002.gguf")));assert!(!split_filename(Path::new("model.gguf")));
        assert!(parse_bytes(&fixture(3,vec![metadata("split.no",2,&2u16.to_le_bytes()),metadata("split.count",2,&2u16.to_le_bytes())])).is_err());
    }
    #[test] fn truncation_and_bad_headers() {
        let b=fixture(3,vec![]);for end in 0..b.len() {assert!(parse_bytes(&b[..end]).is_err(),"prefix {end}");}
        for version in [0,1,4,u32::MAX] {assert!(parse_bytes(&fixture(version,vec![])).is_err());}
        let mut b=b;b[0]=0;assert!(parse_bytes(&b).is_err());
    }
    #[test] fn malformed_metadata_and_bounds() {
        for field in [metadata("general.architecture",8,&text("other")),metadata("badbool",7,&[2]),metadata("unknown",99,&[]),metadata("general.alignment",4,&3u32.to_le_bytes()),metadata("general.name",4,&0u32.to_le_bytes())] {assert!(parse_bytes(&fixture(3,vec![field])).is_err());}
        let mut huge=8u32.to_le_bytes().to_vec();huge.extend_from_slice(&(MAX_ARRAY_ITEMS+1).to_le_bytes());assert!(parse_bytes(&fixture(3,vec![metadata("huge",9,&huge)])).is_err());
        let mut nested=9u32.to_le_bytes().to_vec();nested.extend_from_slice(&0u64.to_le_bytes());assert!(parse_bytes(&fixture(3,vec![metadata("nested",9,&nested)])).is_err());
        assert!(parse_bytes(&fixture(3,vec![metadata("huge",8,&(MAX_STRING_BYTES+1).to_le_bytes())])).is_err());
        assert!(parse_bytes(&fixture(3,vec![metadata("badutf8",8,&[1,0,0,0,0,0,0,0,255])])).is_err());
        let mut b=fixture(3,vec![]);b[8..16].copy_from_slice(&(MAX_TENSORS+1).to_le_bytes());assert!(parse_bytes(&b).is_err());b[8..16].copy_from_slice(&1u64.to_le_bytes());b[16..24].copy_from_slice(&(MAX_METADATA+1).to_le_bytes());assert!(parse_bytes(&b).is_err());
    }
    #[test] fn reader_total_budget_before_io() {
        let mut r=Reader {input:&b"x"[..],consumed:MAX_HEADER_BYTES,size:MAX_HEADER_BYTES+1};assert!(r.bytes(&mut [0]).is_err());
        let mut r=Reader {input:&b""[..],consumed:0,size:u64::MAX};assert!(r.skip(MAX_HEADER_BYTES+1).is_err());
    }
    #[test] fn tensor_offsets_and_dimensions() {
        let b=fixture(3,vec![]);let descriptor_start=24+metadata("general.architecture",8,&text("qwen2")).len();
        let dims=descriptor_start+8+"weight".len();let offset=dims+4+8+4;
        let mut changed=b.clone();changed[dims..dims+4].copy_from_slice(&5u32.to_le_bytes());assert!(parse_bytes(&changed).is_err());
        let mut changed=b.clone();changed[dims+4..dims+12].fill(0);assert!(parse_bytes(&changed).is_err());
        for n in [1u64,32,u64::MAX-31] {let mut changed=b.clone();changed[offset..offset+8].copy_from_slice(&n.to_le_bytes());assert!(parse_bytes(&changed).is_err());}
        let mut changed=b.clone();changed[offset-4..offset].copy_from_slice(&u32::MAX.to_le_bytes());assert!(parse_bytes(&changed).is_err());
        let mut changed=b.clone();changed[offset-4..offset].copy_from_slice(&2u32.to_le_bytes());assert!(parse_bytes(&changed).is_err());
    }
    #[test] fn supported_tensor_extents_require_complete_payload() {
        for kind in 0..=30 {
            let Some((block,bytes))=tensor_layout(kind) else {continue;};
            let mut b=fixture(3,vec![]);let dims=24+metadata("general.architecture",8,&text("qwen2")).len()+8+"weight".len();
            b[dims+4..dims+12].copy_from_slice(&block.to_le_bytes());b[dims+12..dims+16].copy_from_slice(&kind.to_le_bytes());
            let start=b.len()-4;b.resize(start+bytes as usize,0);assert!(parse_bytes(&b).is_ok(),"type {kind}");
            b.pop();assert!(parse_bytes(&b).is_err(),"truncated type {kind}");
        }
    }
    #[test] fn overlapping_tensors_and_overflow_shape_rejected() {
        let mut b=fixture(3,vec![]);let start=24+metadata("general.architecture",8,&text("qwen2")).len();
        let descriptor=b[start..start+8+"weight".len()+4+8+4+8].to_vec();
        b.truncate(start);b[8..16].copy_from_slice(&2u64.to_le_bytes());b.extend_from_slice(&descriptor);
        let mut second=descriptor;second[8]=b'W';b.extend_from_slice(&second);b.resize((b.len()+31)&!31,0);b.extend_from_slice(&[0;4]);assert!(parse_bytes(&b).is_err());
        let mut b=fixture(3,vec![]);let dims=start+8+"weight".len();b[dims..dims+4].copy_from_slice(&2u32.to_le_bytes());
        b[dims+4..dims+12].copy_from_slice(&u64::MAX.to_le_bytes());b.splice(dims+12..dims+12,2u64.to_le_bytes());assert!(parse_bytes(&b).is_err());
    }
    struct Temp(PathBuf);
    impl Temp {fn new()->Self {let p=std::env::temp_dir().join(format!("atomic-gguf-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));fs::create_dir(&p).unwrap();Self(p)}}
    impl Drop for Temp {fn drop(&mut self) {let _=fs::remove_dir_all(&self.0);}}
    #[test] fn profile_roundtrip_and_changed_file() {
        let t=Temp::new();let path=t.0.join("модель.gguf");fs::write(&path,fixture(3,vec![])).unwrap();
        let profile=LocalFileProfile::from_path(&path).unwrap();assert!(profile.selection.is_single_file());assert_eq!(profile.reinspect().unwrap(),profile.selection);
        let round:LocalFileProfile=serde_json::from_str(&serde_json::to_string(&profile).unwrap()).unwrap();assert_eq!(profile,round);
        fs::write(&path,fixture(3,vec![metadata("general.name",8,&text("changed"))])).unwrap();assert!(profile.reinspect().is_err());
        assert!(inspect(&t.0).is_err());assert!(inspect(Path::new("relative.gguf")).is_err());
        let split=t.0.join("model-00001-of-00002.gguf");fs::write(&split,fixture(3,vec![])).unwrap();assert!(!inspect(&split).unwrap().is_single_file());
    }
    #[cfg(unix)]
    #[test] fn rejects_symlink_file_and_ancestor() {
        use std::os::unix::fs::symlink;let t=Temp::new();let original=t.0.join("model.gguf");fs::write(&original,fixture(3,vec![])).unwrap();
        let link=t.0.join("link.gguf");symlink(&original,&link).unwrap();assert!(inspect(&link).is_err());
        let dir=t.0.join("linked");symlink(&t.0,&dir).unwrap();assert!(inspect(&dir.join("model.gguf")).is_err());
    }
}
