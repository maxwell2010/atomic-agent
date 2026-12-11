//! Explicit user-invoked GGUF picker. Selection only: no parsing or execution.
use std::path::PathBuf;

#[cfg(any(windows,test))]
const BUFFER_UNITS:usize=32768;

#[cfg(any(windows,test))]
fn decode_selection(buffer:&[u16])->Result<PathBuf,String>{
    if buffer.is_empty()||buffer.len()>BUFFER_UNITS{return Err("Недопустимый размер буфера выбора файла".into());}
    let end=buffer.iter().position(|u|*u==0).ok_or("Выбранный путь обрезан: нет завершения строки")?;
    if end==0{return Err("Диалог вернул пустой путь файла".into());}
    if buffer[end+1..].iter().any(|u|*u!=0){return Err("Диалог должен вернуть ровно один GGUF-файл".into());}
    let text=String::from_utf16(&buffer[..end]).map_err(|_|"Некорректный Unicode в выбранном пути")?;
    let path=PathBuf::from(&text);
    if !path.extension().and_then(|s|s.to_str()).is_some_and(|s|s.eq_ignore_ascii_case("gguf")) {
        return Err("Выберите файл с расширением .gguf".into());
    }
    Ok(path)
}

pub fn pick_gguf()->Result<Option<PathBuf>,String>{
    #[cfg(windows)] {windows::pick()}
    #[cfg(not(windows))] {Err("Нативный выбор GGUF доступен только в Windows. Укажите путь к модели вручную.".into())}
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ffi::c_void,ptr};
    #[repr(C)]
    struct OpenFileNameW {
        size:u32,
        owner:*mut c_void,
        instance:*mut c_void,
        filter:*const u16,
        custom_filter:*mut u16,
        max_custom_filter:u32,
        filter_index:u32,
        file:*mut u16,
        max_file:u32,
        file_title:*mut u16,
        max_file_title:u32,
        initial_dir:*const u16,
        title:*const u16,
        flags:u32,
        file_offset:u16,
        file_extension:u16,
        default_extension:*const u16,
        custom_data:isize,
        hook:*const c_void,
        template_name:*const u16,
        reserved:*mut c_void,
        reserved_flags:u32,
        flags_ex:u32,
    }
    #[link(name="comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(parameters:*mut OpenFileNameW)->i32;
        fn CommDlgExtendedError()->u32;
    }
    #[link(name="user32")]
    extern "system" {fn GetActiveWindow()->*mut c_void;}
    pub(super) fn pick()->Result<Option<PathBuf>,String>{
        // GetOpenFileName may ignore NOCHANGEDIR; restore process cwd explicitly.
        let original_dir=std::env::current_dir().map_err(|_|"Не удалось запомнить рабочую папку перед выбором модели")?;
        let filter:Vec<u16>="GGUF-модели (*.gguf)\0*.gguf\0\0".encode_utf16().collect();
        let title:Vec<u16>="Выбрать локальную GGUF-модель\0".encode_utf16().collect();
        let extension:Vec<u16>="gguf\0".encode_utf16().collect();
        let mut file=vec![0u16;BUFFER_UNITS];
        let mut parameters=OpenFileNameW {
            size:std::mem::size_of::<OpenFileNameW>() as u32,
            owner:unsafe{GetActiveWindow()},instance:ptr::null_mut(),
            filter:filter.as_ptr(),custom_filter:ptr::null_mut(),max_custom_filter:0,filter_index:1,
            file:file.as_mut_ptr(),max_file:BUFFER_UNITS as u32,file_title:ptr::null_mut(),max_file_title:0,
            initial_dir:ptr::null(),title:title.as_ptr(),
            // EXPLORER | FILEMUSTEXIST | PATHMUSTEXIST | NOCHANGEDIR | DONTADDTORECENT.
            flags:0x00080000|0x00001000|0x00000800|0x00000008|0x02000000,
            file_offset:0,file_extension:0,default_extension:extension.as_ptr(),custom_data:0,
            hook:ptr::null(),template_name:ptr::null(),reserved:ptr::null_mut(),reserved_flags:0,flags_ex:0,
        };
        let selected=unsafe{GetOpenFileNameW(&mut parameters)};
        let error=if selected==0{unsafe{CommDlgExtendedError()}}else{0};
        std::env::set_current_dir(&original_dir).map_err(|_|"Не удалось восстановить рабочую папку после выбора модели")?;
        if selected==0 {
            if error==0{return Ok(None);}
            if error==0x3003{return Err(format!("Путь GGUF не поместился в буфер диалога (CommDlgExtendedError 0x{error:08X})"));}
            return Err(format!("Не удалось выбрать GGUF-файл (CommDlgExtendedError 0x{error:08X})"));
        }
        decode_selection(&file).map(Some)
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]fn structure_matches_windows_abi(){
            #[cfg(target_pointer_width="64")] assert_eq!(std::mem::size_of::<OpenFileNameW>(),152);
            #[cfg(target_pointer_width="32")] assert_eq!(std::mem::size_of::<OpenFileNameW>(),88);
        }
    }
}

#[cfg(test)]mod tests {
    use super::*;
    #[test]fn unicode_spaces_and_case_are_preserved(){let text="/models/Моя модель 35B.GGUF";let mut buffer=vec![0u16;BUFFER_UNITS];let units:Vec<_>=text.encode_utf16().collect();buffer[..units.len()].copy_from_slice(&units);assert_eq!(decode_selection(&buffer).unwrap(),PathBuf::from(text));}
    #[test]fn unterminated_empty_invalid_unicode_and_wrong_extension_are_rejected(){assert!(decode_selection(&[]).is_err());assert!(decode_selection(&[0;8]).is_err());assert!(decode_selection(&[65;BUFFER_UNITS]).is_err());assert!(decode_selection(&[0xD800,0]).is_err());assert!(decode_selection(&"file.exe\0".encode_utf16().collect::<Vec<_>>()).is_err());assert!(decode_selection(&"folder\0one.gguf\0two.gguf\0".encode_utf16().collect::<Vec<_>>()).is_err());}
    #[test]fn buffer_boundary_is_checked_without_truncating(){let mut units=vec![b'a' as u16;BUFFER_UNITS];let suffix:Vec<_>=".gguf\0".encode_utf16().collect();let start=units.len()-suffix.len();units[start..].copy_from_slice(&suffix);assert!(decode_selection(&units).is_ok());units.push(0);assert!(decode_selection(&units).is_err());}
}
