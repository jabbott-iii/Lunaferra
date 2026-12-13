//! The files that the build script embeds in the module, and the loader that gives a script's
//! `require` the files of its own folder from them.

use std::io::{self, Cursor, ErrorKind, Read};

use lunaferra::Loader;

/// A file embedded in the module: its path from the repository's root, written with `/`, and its
/// bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Embedded {
    /// The path, such as `tests/conformance/base.lua`.
    pub(crate) path: &'static str,
    /// The file's bytes.
    pub(crate) bytes: &'static [u8],
}

/// Every embedded file, in the order of their paths, as `build.rs` describes.
pub(crate) static FILES: &[Embedded] = include!(concat!(env!("OUT_DIR"), "/files.rs"));

/// Returns the bytes of the file at `path` among `files`, which are in the order of their paths.
pub(crate) fn find(files: &[Embedded], path: &str) -> Option<&'static [u8]> {
    files
        .binary_search_by(|file| file.path.cmp(path))
        .ok()
        .and_then(|index| files.get(index))
        .map(|file| file.bytes)
}

/// The loader of a script's `package` library: the embedded files in the script's folder and the
/// folders inside it, as `FileAccess::ReadOnly` of that folder gives them to the conformance
/// runner.
#[derive(Debug)]
pub(crate) struct FolderLoader {
    /// The embedded files.
    pub(crate) files: &'static [Embedded],
    /// The script's folder, from the repository's root, such as `tests/conformance`.
    pub(crate) folder: &'static str,
}

impl Loader for FolderLoader {
    /// Opens the file that `path`, relative to the folder, names. A path that starts at the root,
    /// or that leaves the folder through `..`, isn't there, as one outside the folder reads as
    /// missing under the conformance runner's policy.
    fn open(&self, path: &[u8]) -> io::Result<Box<dyn Read>> {
        let path = str::from_utf8(path).map_err(|_| ErrorKind::NotFound)?;
        if path.starts_with('/') {
            return Err(ErrorKind::NotFound.into());
        }
        let mut full = String::from(self.folder);
        for part in path.split('/') {
            match part {
                "" | "." => {}
                ".." => return Err(ErrorKind::NotFound.into()),
                part => {
                    full.push('/');
                    full.push_str(part);
                }
            }
        }
        find(self.files, &full)
            .map(|bytes| Box::new(Cursor::new(bytes)) as Box<dyn Read>)
            .ok_or_else(|| ErrorKind::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{ErrorKind, Read};

    use lunaferra::Loader;

    use super::{Embedded, FILES, FolderLoader, find};

    const FILES_OF_A_TEST: &[Embedded] = &[
        Embedded {
            path: "tests/a/b.lua",
            bytes: b"return 1",
        },
        Embedded {
            path: "tests/a/c/d.lua",
            bytes: b"return 2",
        },
        Embedded {
            path: "tests/e.lua",
            bytes: b"return 3",
        },
    ];

    fn opened(loader: &FolderLoader, path: &[u8]) -> Result<String, ErrorKind> {
        let mut text = String::new();
        loader
            .open(path)
            .map_err(|error| error.kind())?
            .read_to_string(&mut text)
            .unwrap();
        Ok(text)
    }

    #[test]
    fn the_embedded_files_are_in_the_order_of_their_paths() {
        assert!(FILES.windows(2).all(|pair| pair[0].path < pair[1].path));
    }

    #[test]
    fn embeds_the_scripts_their_outputs_logs_and_modules_and_the_saved_fuzz_inputs() {
        for path in [
            "tests/conformance/hello.lua",
            "tests/conformance/reference/hello.out",
            "tests/conformance/logs/hello.log",
            "tests/conformance/require/counter.lua",
            "tests/extensions/gc/weak.lua",
            "tests/extensions/gc/weak.out",
            "fuzz/regressions/chunk/52d5f58586dd4de9.bin",
        ] {
            assert!(find(FILES, path).is_some(), "{path} is embedded");
        }
    }

    #[test]
    fn leaves_out_the_twins_and_their_modules() {
        assert_eq!(find(FILES, "tests/conformance/reference/hello.lua"), None);
        assert_eq!(
            find(FILES, "tests/conformance/reference/require/counter.lua"),
            None
        );
    }

    #[test]
    fn finds_a_file_by_its_path() {
        assert_eq!(
            find(FILES_OF_A_TEST, "tests/a/c/d.lua"),
            Some(&b"return 2"[..])
        );
        assert_eq!(find(FILES_OF_A_TEST, "tests/a/c"), None);
    }

    #[test]
    fn the_loader_opens_the_files_of_its_folder_and_those_inside_it() {
        let loader = FolderLoader {
            files: FILES_OF_A_TEST,
            folder: "tests/a",
        };
        assert_eq!(opened(&loader, b"./b.lua"), Ok("return 1".to_owned()));
        assert_eq!(opened(&loader, b"b.lua"), Ok("return 1".to_owned()));
        assert_eq!(opened(&loader, b"./c//./d.lua"), Ok("return 2".to_owned()));
    }

    #[test]
    fn the_loader_finds_no_file_outside_its_folder() {
        let loader = FolderLoader {
            files: FILES_OF_A_TEST,
            folder: "tests/a",
        };
        assert_eq!(opened(&loader, b"../e.lua"), Err(ErrorKind::NotFound));
        assert_eq!(opened(&loader, b"c/../b.lua"), Err(ErrorKind::NotFound));
        assert_eq!(opened(&loader, b"/tests/a/b.lua"), Err(ErrorKind::NotFound));
        assert_eq!(opened(&loader, b"./missing.lua"), Err(ErrorKind::NotFound));
        assert_eq!(opened(&loader, b"\xff.lua"), Err(ErrorKind::NotFound));
    }
}
