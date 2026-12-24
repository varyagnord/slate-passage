// One dedicated worker per instance. JS writes only into the allocated input.
#[path = "../../../crates/app/src/services/archive_rules.rs"]
mod rules;
use std::{
    cell::RefCell,
    io::{Cursor, Read},
};
thread_local! {static BUF:RefCell<Vec<u8>>=const{RefCell::new(Vec::new())};}
#[unsafe(no_mangle)]
pub extern "C" fn reserve(n: usize) -> *mut u8 {
    if n > 32 * 1024 * 1024 {
        return std::ptr::null_mut();
    }
    BUF.with_borrow_mut(|b| {
        b.resize(n, 0);
        b.as_mut_ptr()
    })
}
fn parse(input: &[u8]) -> Option<Vec<u8>> {
    let mut z = zip::ZipArchive::new(Cursor::new(input)).ok()?;
    if z.len() > 10000 {
        return None;
    }
    let mut entries = vec![];
    let mut found = [None, None, None];
    for i in 0..z.len() {
        let f = z.by_index_raw(i).ok()?;
        let name = f.name();
        if name.len() > 1024 || f.enclosed_name().is_none() {
            return None;
        }
        entries.push(name.to_owned());
        let n = name.to_ascii_lowercase();
        let slot = if n == "manifest.json" {
            0
        } else if !n.contains('/') && rules::install_json(&n) {
            1
        } else if !n.contains('/') && rules::install_xml(&n) {
            2
        } else {
            continue;
        };
        if found[slot].replace(i).is_some() || f.size() > 262144 || f.compressed_size() > 524288 {
            return None;
        }
    }
    let (k, i) = found
        .into_iter()
        .enumerate()
        .find_map(|(k, i)| i.map(|i| (k, i)))?;
    let mut data = Vec::new();
    z.by_index(i)
        .ok()?
        .take(262145)
        .read_to_end(&mut data)
        .ok()?;
    if data.is_empty() || data.len() > 262144 {
        return None;
    }
    let mut out = serde_json::to_vec(
        &serde_json::json!({"entries":entries,"kind":(["manifest","oc4_json","ocmod_xml"][k])}),
    )
    .ok()?;
    out.push(0);
    out.extend(data);
    Some(out)
}
#[unsafe(no_mangle)]
pub extern "C" fn analyze() -> usize {
    BUF.with_borrow_mut(|b| {
        if let Some(out) = parse(b) {
            *b = out;
            b.len()
        } else {
            0
        }
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn result() -> *const u8 {
    BUF.with_borrow(|b| b.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    fn fixture(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, data) in entries {
            archive
                .start_file(
                    *name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }
    #[test]
    fn root_priority() {
        let input = fixture(&[
            ("install.xml", b"xml"),
            ("install.json", b"json"),
            ("manifest.json", b"primary"),
        ]);
        assert!(parse(&input).unwrap().ends_with(b"\0primary"));
        assert!(
            parse(&fixture(&[("INSTALL.XML", b"mod")]))
                .unwrap()
                .ends_with(b"\0mod")
        );
    }
    #[test]
    fn invalid_input() {
        assert!(parse(b"not an archive").is_none());
        assert!(parse(&fixture(&[("dir/install.xml", b"nested")])).is_none());
        assert!(parse(&fixture(&[("install.xml", b"")])).is_none());
        assert!(parse(&fixture(&[("install.xml", b"x"), ("INSTALL.XML", b"y")])).is_none());
        assert!(parse(&fixture(&[("install.json", &vec![0; 262145])])).is_none());
    }
}
