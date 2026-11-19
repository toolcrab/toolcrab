//! Helpers for tests in all crates (feature `test-support`; not part of the app).

use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A fresh empty directory under the system temp dir, removed again when dropped. Keep it in
/// a variable for as long as the test uses the directory.
pub struct TempDir(PathBuf);

impl TempDir {
    /// `<temp>/toolcrab-test-<pid>-<name>`, emptied first if a crashed run left it behind.
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("toolcrab-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("cannot create a test directory");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The field names a derived `Deserialize` of the struct `T` reads (its config keys),
/// whether or not they are ever written. Panics when `T` does not deserialize as a struct.
pub fn field_names<T: serde::de::DeserializeOwned>() -> &'static [&'static str] {
    use serde::de::{Error, Visitor, value};

    struct Probe<'a>(&'a mut Option<&'static [&'static str]>);

    impl<'de> serde::Deserializer<'de> for Probe<'_> {
        type Error = value::Error;

        fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, value::Error> {
            Err(value::Error::custom("not a struct"))
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            _: &'static str,
            fields: &'static [&'static str],
            _: V,
        ) -> Result<V::Value, value::Error> {
            *self.0 = Some(fields);
            Err(value::Error::custom("only the field names were wanted"))
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
            byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
            identifier ignored_any
        }
    }

    let mut fields = None;
    let _ = T::deserialize(Probe(&mut fields));
    fields.expect("a struct with named fields")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    #[allow(dead_code)]
    struct Probed {
        one: bool,
        #[serde(rename = "renamed")]
        two: u8,
    }

    #[test]
    fn field_names_are_the_config_keys_of_a_struct() {
        assert_eq!(field_names::<Probed>(), ["one", "renamed"]);
    }

    #[test]
    fn directory_exists_while_held_and_is_gone_after_drop() {
        let dir = TempDir::new("testing-guard");
        let path = dir.path().to_path_buf();
        std::fs::write(dir.join("file"), b"x").unwrap();
        assert!(path.join("file").exists());
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn leftovers_of_an_earlier_run_are_emptied() {
        let first = TempDir::new("testing-reuse");
        std::fs::write(first.join("old"), b"x").unwrap();
        std::mem::forget(first);
        let second = TempDir::new("testing-reuse");
        assert_eq!(std::fs::read_dir(second.path()).unwrap().count(), 0);
    }
}
