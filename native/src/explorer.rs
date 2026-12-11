//! Select a validated saved file in Explorer. No command line or file execution.
use std::path::Path;

fn selection_path(path:&Path)->Result<std::path::PathBuf,String>{
    let text=path.to_str().ok_or("Путь файла не является Unicode")?;
    let text=if let Some(local)=text.strip_prefix("\\\\?\\") {
        if local.as_bytes().get(1)!=Some(&b':')||!local.as_bytes()[0].is_ascii_alphabetic(){return Err("Проводник допускает только локальный путь диска".into());}
        local
    }else{text};
    if text.starts_with("\\\\")||text.starts_with("//")||text.chars().any(|c|c=='\0') {return Err("Сетевые и device-пути для выделения запрещены".into());}
    let path=std::path::PathBuf::from(text);
    if !path.is_absolute()||path.parent().is_none(){return Err("Нужен абсолютный путь обычного файла".into());}
    Ok(path)
}

pub fn reveal(root:&str, relative:&str)->Result<(),String>{
    let canonical=crate::workspace::file_reference_path(root,relative)?;
    let path=selection_path(&canonical)?;
    #[cfg(windows)] {windows::select(&path)}
    #[cfg(not(windows))] {let _=path;Err("Выделение в Проводнике доступно только в Windows".into())}
}

#[cfg(windows)]
mod windows {
    use std::{ffi::c_void,path::Path,ptr};
    #[link(name="ole32")]
    extern "system" {fn CoInitializeEx(reserved:*mut c_void,mode:u32)->i32;fn CoUninitialize();}
    #[link(name="shell32")]
    extern "system" {
        fn ILCreateFromPathW(path:*const u16)->*mut c_void;
        fn ILFindLastID(pidl:*const c_void)->*const c_void;
        fn ILFree(pidl:*mut c_void);
        fn SHOpenFolderAndSelectItems(folder:*const c_void,count:u32,children:*const *const c_void,flags:u32)->i32;
    }
    struct Com(bool);
    impl Drop for Com {fn drop(&mut self){if self.0{unsafe{CoUninitialize();}}}}
    struct Pidl(*mut c_void);
    impl Drop for Pidl {fn drop(&mut self){if !self.0.is_null(){unsafe{ILFree(self.0);}}}}
    fn wide(path:&Path)->Result<Vec<u16>,String>{
        use std::os::windows::ffi::OsStrExt;
        let mut units:Vec<_>=path.as_os_str().encode_wide().collect();
        if units.contains(&0){return Err("NUL в пути файла запрещён".into());}units.push(0);Ok(units)
    }
    pub(super) fn select(path:&Path)->Result<(),String>{
        let parent=path.parent().ok_or("Нет папки файла")?;
        let parent=wide(parent)?;let file=wide(path)?;
        unsafe {
            let result=CoInitializeEx(ptr::null_mut(),0x2|0x4);
            // An existing MTA is already initialized; do not uninitialize its owner.
            if result<0&&result!=0x80010106u32 as i32{return Err(format!("Не удалось подготовить Проводник (HRESULT 0x{:08X})",result as u32));}
            let _com=Com(result>=0);
            let folder=Pidl(ILCreateFromPathW(parent.as_ptr()));
            let file=Pidl(ILCreateFromPathW(file.as_ptr()));
            if folder.0.is_null()||file.0.is_null(){return Err("Проводник не смог найти папку или файл".into());}
            let child=ILFindLastID(file.0);
            if child.is_null(){return Err("Не найден элемент для выделения".into());}
            let result=SHOpenFolderAndSelectItems(folder.0,1,&child,0);
            if result<0{return Err(format!("Не удалось выделить файл в Проводнике (HRESULT 0x{:08X})",result as u32));}
        }
        Ok(())
    }
}

#[cfg(test)]mod tests{
    use super::*;
    #[test]fn selection_requires_fresh_regular_scoped_file(){
        let root=std::env::temp_dir().join(format!("explorer-tests-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&root).unwrap();
        let name="пример, файл.txt";std::fs::write(root.join(name),b"saved").unwrap();
        let path=crate::workspace::file_reference_path(root.to_str().unwrap(),name).unwrap();assert!(path.is_absolute());assert_eq!(path.file_name().unwrap(),name);
        assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),"../outside.txt").is_err());assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),"missing.txt").is_err());assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),".").is_err());
        std::fs::remove_file(root.join(name)).unwrap();assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),name).is_err());std::fs::remove_dir(root).unwrap();
    }
    #[cfg(unix)]#[test]fn linked_files_cannot_be_selected(){use std::os::unix::fs::symlink;let root=std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());std::fs::create_dir(&root).unwrap();std::fs::write(root.join("original.txt"),b"x").unwrap();symlink(root.join("original.txt"),root.join("link.txt")).unwrap();std::fs::hard_link(root.join("original.txt"),root.join("hard.txt")).unwrap();assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),"link.txt").is_err());assert!(crate::workspace::file_reference_path(root.to_str().unwrap(),"hard.txt").is_err());for name in ["link.txt","hard.txt","original.txt"]{std::fs::remove_file(root.join(name)).unwrap();}std::fs::remove_dir(root).unwrap();}
    #[test]fn unsafe_shell_paths_are_rejected_without_launching(){for path in ["relative.txt","//server/file.txt","\\\\server\\file.txt","\\\\?\\UNC\\server\\file.txt","\\\\.\\device"]{assert!(selection_path(Path::new(path)).is_err(),"{path}");}}
    #[cfg(windows)]#[test]fn canonical_drive_prefix_preserves_commas_and_unicode(){let drive=["Q",":\\папка\\пример, файл.txt"].concat();let canonical=format!("\\\\?\\{drive}");assert_eq!(selection_path(Path::new(&canonical)).unwrap(),std::path::PathBuf::from(drive));}
}
