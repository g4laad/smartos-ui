use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use http::{header::AUTHORIZATION, HeaderMap, HeaderValue};
use subtle::ConstantTimeEq;

pub struct ExecutorToken([u8; 64]);

impl fmt::Debug for ExecutorToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ExecutorToken([REDACTED])")
    }
}

fn invalid_token() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid executor credential file",
    )
}

impl ExecutorToken {
    pub fn read(path: &Path) -> io::Result<Self> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(invalid_token());
        }
        let mut file = File::open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file() {
            return Err(invalid_token());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.dev() != metadata.dev()
                || opened.ino() != metadata.ino()
                || opened.mode() & 0o077 != 0
            {
                return Err(invalid_token());
            }
            #[cfg(target_os = "illumos")]
            if opened.uid() != 0 {
                return Err(invalid_token());
            }
        }
        let mut bytes = [0; 66];
        let mut length = 0;
        while length < bytes.len() {
            let count = file.read(&mut bytes[length..])?;
            if count == 0 {
                break;
            }
            length += count;
        }
        if !(length == 64 || (length == 65 && bytes[64] == b'\n'))
            || !bytes[..64].iter().all(|byte| {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
            })
        {
            return Err(invalid_token());
        }
        let mut token = [0; 64];
        token.copy_from_slice(&bytes[..64]);
        Ok(Self(token))
    }

    pub fn authorization_value(&self) -> HeaderValue {
        let mut bytes = [0; 71];
        bytes[..7].copy_from_slice(b"Bearer ");
        bytes[7..].copy_from_slice(&self.0);
        // Both the literal prefix and validated hex token are valid header bytes.
        let mut value = HeaderValue::from_bytes(&bytes)
            .expect("validated executor token must be a header value");
        value.set_sensitive(true);
        value
    }

    pub fn authorizes(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(AUTHORIZATION).iter();
        let Some(value) = values.next() else {
            return false;
        };
        if values.next().is_some() {
            return false;
        }
        let bytes = value.as_bytes();
        bytes.len() == 71
            && bytes.starts_with(b"Bearer ")
            && bool::from(self.0.ct_eq(&bytes[7..]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
    use uuid::Uuid;

    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("executor-token-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn write(&self, bytes: &[u8]) -> std::path::PathBuf {
            let path = self.0.join("token");
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            path
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn accepts_hex_with_only_an_optional_final_newline() {
        for ending in ["", "\n"] {
            let fixture = Fixture::new();
            let path = fixture
                .write(format!("{}{}", "ab09".repeat(16), ending).as_bytes());
            let token = ExecutorToken::read(&path).unwrap();
            let value = token.authorization_value();
            assert!(value.is_sensitive());
            let mut headers = HeaderMap::new();
            headers.insert(AUTHORIZATION, value);
            assert!(token.authorizes(&headers));
            assert_eq!(format!("{token:?}"), "ExecutorToken([REDACTED])");
        }
    }

    #[test]
    fn rejects_empty_short_uppercase_extra_newline_and_oversized_credentials() {
        for bytes in [
            Vec::new(),
            vec![b'a'; 63],
            vec![b'A'; 64],
            [vec![b'a'; 64], b"\n\n".to_vec()].concat(),
            vec![b'a'; 4096],
            [vec![b'a'; 63], vec![b'g']].concat(),
        ] {
            let fixture = Fixture::new();
            assert!(ExecutorToken::read(&fixture.write(&bytes)).is_err());
        }
    }

    #[test]
    fn rejects_missing_nonregular_linked_and_accessible_files() {
        let fixture = Fixture::new();
        assert!(ExecutorToken::read(&fixture.0.join("missing")).is_err());
        assert!(ExecutorToken::read(&fixture.0).is_err());
        let path = fixture.write(&[b'a'; 64]);
        let link = fixture.0.join("link");
        symlink(&path, &link).unwrap();
        assert!(ExecutorToken::read(&link).is_err());
        for mode in [0o640, 0o604, 0o601, 0o610] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))
                .unwrap();
            assert!(ExecutorToken::read(&path).is_err());
        }
    }

    #[test]
    fn rejects_missing_wrong_duplicate_and_malformed_authorization() {
        let fixture = Fixture::new();
        let token = ExecutorToken::read(&fixture.write(&[b'a'; 64])).unwrap();
        let mut headers = HeaderMap::new();
        assert!(!token.authorizes(&headers));
        for value in [
            "Bearer bad".to_string(),
            format!("Bearer {}", "b".repeat(64)),
            format!("Basic {}", "a".repeat(64)),
            format!("Bearer {} ", "a".repeat(64)),
        ] {
            headers
                .insert(AUTHORIZATION, HeaderValue::from_str(&value).unwrap());
            assert!(!token.authorizes(&headers));
        }
        headers.insert(AUTHORIZATION, token.authorization_value());
        headers.append(AUTHORIZATION, token.authorization_value());
        assert!(!token.authorizes(&headers));
    }
}
