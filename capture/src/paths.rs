use std::path::{Path, PathBuf};

/// Parse one absolute path or the local file URLs in a clipboard URI list.
pub fn file_paths(text: &str) -> Option<Vec<PathBuf>> {
    if !text.contains(['\r', '\n', '\0']) && Path::new(text).is_absolute() {
        return Some(vec![PathBuf::from(text)]);
    }
    let mut paths = Vec::new();
    for line in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let uri = url::Url::parse(line).ok()?;
        if uri.scheme() != "file" || uri.query().is_some() || uri.fragment().is_some() {
            return None;
        }
        let path = uri.to_file_path().ok()?;
        if path.as_os_str().as_encoded_bytes().contains(&0) {
            return None;
        }
        paths.push(path);
        if paths.len() > 64 {
            return None;
        }
    }
    (!paths.is_empty()).then_some(paths)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn accepts_local_paths_and_uri_lists_with_escaped_names() {
        assert_eq!(
            file_paths("/tmp/Example file.txt"),
            Some(vec![PathBuf::from("/tmp/Example file.txt")])
        );
        assert_eq!(
            file_paths(
                "# copied files\r\nfile:///tmp/Example%20file.txt\r\nfile://localhost/tmp/Other\r\n"
            ),
            Some(vec![
                PathBuf::from("/tmp/Example file.txt"),
                PathBuf::from("/tmp/Other")
            ])
        );
        for invalid in [
            "file://remote/tmp/example",
            "file:///tmp/%00",
            "file:///tmp/a#fragment",
            "file:///tmp/a\nhttps://example.com",
            "relative/path",
            "/tmp/embedded\0null",
        ] {
            assert!(file_paths(invalid).is_none(), "{invalid}");
        }
    }
}
