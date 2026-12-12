use std::path::{Path, PathBuf};

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:@".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn path_to_uri(path: &Path, windows: bool) -> Option<String> {
    let text = path.to_str()?;
    if text.contains('\0') {
        return None;
    }
    if !windows {
        return text
            .starts_with('/')
            .then(|| format!("file://{}", encode(text)));
    }
    let text = text.replace('\\', "/");
    if let Some(rest) = text.strip_prefix("//") {
        let (host, path) = rest.split_once('/')?;
        if host.is_empty() || path.is_empty() {
            return None;
        }
        return Some(format!("file://{}/{}", encode(host), encode(path)));
    }
    let bytes = text.as_bytes();
    let drive = bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/');
    drive.then(|| format!("file:///{}", encode(&text)))
}

pub fn uri_to_path(uri: &str, windows: bool) -> Option<PathBuf> {
    if !uri.get(..5)?.eq_ignore_ascii_case("file:") {
        return None;
    }
    let rest = &uri[5..];
    let rest = rest.split(['#', '?']).next()?;
    let (host, raw) = match rest.strip_prefix("//") {
        Some(authority) => match authority.find('/') {
            Some(slash) => (&authority[..slash], &authority[slash..]),
            None => (authority, ""),
        },
        None => ("", rest),
    };
    let path = decode(raw)?;
    if path.contains('\0') || !path.starts_with('/') {
        return None;
    }
    if !windows {
        return host.is_empty().then(|| PathBuf::from(path));
    }
    if !host.is_empty() {
        let host = decode(host)?;
        return Some(PathBuf::from(format!(
            "\\\\{host}{}",
            path.replace('/', "\\")
        )));
    }
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && (bytes.len() == 3 || bytes[3] == b'/');
    if !drive {
        return None;
    }
    let rest = &path[3..];
    let rest = if rest.is_empty() {
        "\\".to_string()
    } else {
        rest.replace('/', "\\")
    };
    Some(PathBuf::from(format!(
        "{}:{rest}",
        (bytes[1] as char).to_ascii_uppercase()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_round_trip_with_escapes() {
        let path = Path::new("/a b/ü/#x%.rs");
        let uri = path_to_uri(path, false).unwrap();
        assert_eq!(uri, "file:///a%20b/%C3%BC/%23x%25.rs");
        assert_eq!(uri_to_path(&uri, false), Some(path.to_path_buf()));
        assert_eq!(
            path_to_uri(Path::new("/a/b"), false).unwrap(),
            "file:///a/b"
        );
    }

    #[test]
    fn unix_rejections() {
        assert_eq!(path_to_uri(Path::new("rel/x"), false), None);
        assert_eq!(uri_to_path("file://host/x", false), None);
        assert_eq!(uri_to_path("http://x/y", false), None);
        assert_eq!(uri_to_path("file:///a%00b", false), None);
        assert_eq!(uri_to_path("file:///a%zz", false), None);
        assert_eq!(uri_to_path("file:///a%FF", false), None);
        assert_eq!(uri_to_path("untitled:Untitled-1", false), None);
        assert_eq!(uri_to_path("file:/a/b", false), Some(PathBuf::from("/a/b")));
        assert_eq!(uri_to_path("FILE:///a", false), Some(PathBuf::from("/a")));
    }

    #[test]
    fn windows_drive_and_unc() {
        assert_eq!(
            path_to_uri(Path::new("C:\\dir\\f g.rs"), true).unwrap(),
            "file:///C:/dir/f%20g.rs"
        );
        assert_eq!(
            path_to_uri(Path::new("\\\\server\\share\\x"), true).unwrap(),
            "file://server/share/x"
        );
        assert_eq!(path_to_uri(Path::new("dir\\x"), true), None);
        assert_eq!(path_to_uri(Path::new("/a"), true), None);
        for uri in [
            "file:///c:/dir/f.rs",
            "file:///C%3A/dir/f.rs",
            "file:///C:/dir/f.rs",
        ] {
            assert_eq!(
                uri_to_path(uri, true),
                Some(PathBuf::from("C:\\dir\\f.rs")),
                "{uri}"
            );
        }
        assert_eq!(
            uri_to_path("file://server/share/x", true),
            Some(PathBuf::from("\\\\server\\share\\x"))
        );
        assert_eq!(uri_to_path("file:///c:", true), Some(PathBuf::from("C:\\")));
        assert_eq!(uri_to_path("file:///foo/bar", true), None);
    }
}
