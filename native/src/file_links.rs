//! Candidate links are advisory. Validate again on click; never read file content here.
use std::collections::{BTreeMap, BTreeSet};

fn equal(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.to_lowercase() == b.to_lowercase() } else { a == b }
}
fn prefix<'a>(path: &'a str, root: &str) -> Option<&'a str> {
    let head=path.get(..root.len())?;
    if equal(head,root) && path.as_bytes().get(root.len())==Some(&b'/') {path.get(root.len()+1..)} else {None}
}
fn trim_reference(raw: &str) -> &str {
    raw.trim().trim_start_matches(|c:char| "`\"'«»*[](),;!?".contains(c))
        .trim_end_matches(|c:char| "`\"'«»*[](),;.!?".contains(c))
}
fn normalize(root:&str, project:Option<&str>, reference:&str)->Option<String> {
    let mut raw=reference;
    // Drop editor coordinates, preserving the drive-letter colon.
    for _ in 0..2 {
        if let Some((head,tail))=raw.rsplit_once(':') {
            if !tail.is_empty()&&tail.bytes().all(|b|b.is_ascii_digit()) {raw=head;}else{break;}
        }
    }
    if raw.is_empty()||raw.len()>1024||raw.starts_with("\\\\")||raw.starts_with("//")||raw.contains("://")||raw.to_ascii_lowercase().starts_with("www.")||raw.chars().any(char::is_control){return None;}
    let path=raw.replace('\\',"/");let root=root.replace('\\',"/");let root=root.trim_end_matches('/');
    let drive=path.as_bytes().get(1)==Some(&b':')&&path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)&&path.as_bytes().get(2)==Some(&b'/');
    let absolute=drive||path.starts_with('/');
    let mut relative=if absolute {prefix(&path,root)?.to_owned()}else{path};
    if relative.contains(':')||relative.split('/').any(|p|p.is_empty()||matches!(p,"."|"..")){return None;}
    if let Some(project)=project {
        if project.is_empty()||matches!(project,"."|"..")||project.contains(['/', '\\', ':'])||project.chars().any(char::is_control){return None;}
        if let Some(rest)=prefix(&relative,project) {relative=format!("{project}/{rest}");}
        else if absolute {return None;}
        else {relative=format!("{project}/{relative}");}
    }
    Some(relative)
}
fn plausible(reference:&str)->bool {
    reference.contains(['.','/','\\']) || ["Dockerfile","Makefile","LICENSE","README"].contains(&reference)
}
/// Map the original visible reference (including optional :line:column) to a
/// validated workspace-relative path. At most 64 distinct candidate mentions
/// cause metadata checks; fenced examples and URL tokens are not candidates.
pub fn extract(root:&str, project:Option<&str>, markdown:&str)->BTreeMap<String,String> {
    let mut result=BTreeMap::new();let mut attempted=BTreeSet::new();let mut fence:Option<(char,usize)>=None;
    let mut consider=|raw:&str, inline:bool| {
        let display=trim_reference(raw);
        if display.is_empty()||(!inline&&!plausible(display))||attempted.contains(display)||attempted.len()>=64{return;}
        attempted.insert(display.to_owned());
        if let Some(path)=normalize(root,project,display) {
            if crate::workspace::file_reference(root,&path)==Ok(true){result.insert(display.to_owned(),path);}
        }
    };
    for line in markdown.lines() {
        let trimmed=line.trim_start();let marker=trimmed.chars().next();
        let fenced=marker.is_some_and(|c|matches!(c,'`'|'~')&&trimmed.chars().take_while(|x|*x==c).count()>=3);
        if fenced {
            let marker=marker.unwrap();let count=trimmed.chars().take_while(|c|*c==marker).count();
            if let Some((active,minimum))=fence {if marker==active&&count>=minimum&&trimmed[count..].trim().is_empty(){fence=None;}}
            else {fence=Some((marker,count));}
            continue;
        }
        if fence.is_some(){continue;}
        let mut plain=String::new();let mut rest=line;
        while let Some(start)=rest.find('`') {
            plain.push_str(&rest[..start]);plain.push(' ');
            let count=rest[start..].chars().take_while(|c|*c=='`').count();let delimiter="`".repeat(count);let content=&rest[start+count..];
            if let Some(end)=content.find(&delimiter){consider(&content[..end],true);rest=&content[end+count..];}else{rest=content;break;}
        }
        plain.push_str(rest);
        for token in plain.split(|c:char|c.is_whitespace()||c=='|') {consider(token,false);}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(std::path::PathBuf);
    impl Fixture {fn new()->Self{let p=std::env::temp_dir().join(format!("file-links-{}",uuid::Uuid::new_v4()));std::fs::create_dir_all(p.join("project/src")).unwrap();Self(p)}fn root(&self)->&str{self.0.to_str().unwrap()}}
    impl Drop for Fixture {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
    #[test]fn prose_table_inline_spaces_unicode_and_coordinates_are_existing_only(){
        let f=Fixture::new();for name in ["REPORT.md","имя файла.txt","src/main.py"]{std::fs::write(f.0.join("project").join(name),b"content need not be read").unwrap();}
        let map=extract(f.root(),Some("project"),"| REPORT.md | `имя файла.txt` |\nЧитайте src/main.py:12:3, missing.md.\n```text\nREPORT.md\n```\nhttps://example.com/REPORT.md");
        assert_eq!(map.len(),3);assert_eq!(map["REPORT.md"],"project/REPORT.md");assert_eq!(map["имя файла.txt"],"project/имя файла.txt");assert_eq!(map["src/main.py:12:3"],"project/src/main.py");
        assert!(extract(f.root(),Some("project"),"~~~\nREPORT.md\n~~~").is_empty());
        assert!(extract(f.root(),Some("project"),"````rust\n```\nREPORT.md\n````").is_empty());
        let large=f.0.join("project/large.bin");std::fs::File::create(&large).unwrap().set_len(2*1024*1024).unwrap();assert_eq!(extract(f.root(),Some("project"),"large.bin")["large.bin"],"project/large.bin");
        std::fs::write(f.0.join("project/.gitignore"),b"x").unwrap();assert_eq!(extract(f.root(),Some("project"),"`.gitignore`")[".gitignore"],"project/.gitignore");
        std::fs::remove_file(f.0.join("project/REPORT.md")).unwrap();assert!(extract(f.root(),Some("project"),"REPORT.md").is_empty());
    }
    #[test]fn traversal_absolute_siblings_devices_and_urls_never_escape_scope(){
        let f=Fixture::new();std::fs::write(f.0.join("project/yes.txt"),b"yes").unwrap();std::fs::create_dir(f.0.join("other")).unwrap();std::fs::write(f.0.join("other/no.txt"),b"no").unwrap();
        for path in ["../other/no.txt","project/../other/no.txt","\\\\server\\file.txt","\\\\?\\drive\\file.txt","file:///private.txt","https://host/yes.txt"]{assert!(normalize(f.root(),Some("project"),path).is_none(),"{path}");}
        let absolute=f.0.join("project/yes.txt").to_string_lossy().into_owned();assert_eq!(normalize(f.root(),Some("project"),&absolute),Some("project/yes.txt".into()));
        let other=f.0.join("other/no.txt").to_string_lossy().into_owned();assert!(normalize(f.root(),Some("project"),&other).is_none());assert!(extract(f.root(),Some("project"),"other/no.txt").is_empty());
        assert!(normalize(f.root(),None,&format!("{}-sibling/private.txt",f.root())).is_none());
        let drive=["Q",":/workspace"].concat();assert_eq!(normalize(&drive,None,&format!("{drive}/file.txt:10:2")),Some("file.txt".into()));assert!(normalize(&drive,None,&format!("{drive}-other/file.txt")).is_none());
        if cfg!(windows){assert_eq!(normalize(&drive,None,&format!("{}/file.txt",drive.to_lowercase())),Some("file.txt".into()));}
    }
    #[cfg(unix)]#[test]fn links_hardlinks_and_directories_are_not_clickable(){use std::os::unix::fs::symlink;let f=Fixture::new();std::fs::write(f.0.join("original.txt"),b"original").unwrap();symlink(f.0.join("original.txt"),f.0.join("project/linked.txt")).unwrap();std::fs::hard_link(f.0.join("original.txt"),f.0.join("project/hard.txt")).unwrap();assert!(extract(f.root(),Some("project"),"linked.txt hard.txt src/").is_empty());}
    #[test]fn candidate_checks_and_results_are_bounded(){let f=Fixture::new();let mut text=String::new();for i in 0..80{let n=format!("file-{i}.txt");std::fs::write(f.0.join("project").join(&n),b"x").unwrap();text.push_str(&format!("{n} "));}assert_eq!(extract(f.root(),Some("project"),&text).len(),64);}
}
