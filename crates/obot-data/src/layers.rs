//! One of the player's archives with the packs that lie over it.
//!
//! TrueSRO's client reads a file from the highest layer that has it
//! (`docs/protocol/asset_packs.md`, "Rules"; `assets/asset_archives.gd`):
//! its folder of loose files, then the packs, the later one before the
//! earlier, then the game's own archive. A bot that read the archive alone
//! would know other tables than the game shows: a pack may bring the names
//! of the skills.

use std::path::{Path, PathBuf};

use truesro_native::core::{pk2::path_segments, pk2::Archive, pk3::Pk3, pk3::MAX_ENTRY_BYTES};

use crate::DataError;

/// One layer: an archive, or a folder of loose files.
enum Layer {
    Pk2(Box<Archive>),
    Pk3(Box<Pk3>),
    Folder(PathBuf),
}

impl Layer {
    /// Opens what is at `path`, by what it is: a folder, a `.pk3` or
    /// `.zip`, and anything else as a `.pk2`.
    fn open(path: &str) -> Result<Layer, String> {
        let at = Path::new(path);
        if at.is_dir() {
            return Ok(Layer::Folder(at.to_owned()));
        }
        let zip = at
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pk3") || e.eq_ignore_ascii_case("zip"));
        if zip {
            Pk3::open(path).map(|pack| Layer::Pk3(Box::new(pack)))
        } else {
            Archive::open(path).map(|archive| Layer::Pk2(Box::new(archive)))
        }
    }

    /// The bytes of the file at `path`; `None` when this layer has none.
    fn file(&self, path: &str) -> Option<Result<Vec<u8>, String>> {
        match self {
            Layer::Pk2(archive) => {
                let entry = archive.find(path).filter(|entry| !entry.is_dir)?;
                Some(match archive.read(entry.offset, entry.size) {
                    Ok(data) if data.len() as u64 != entry.size => Err(format!(
                        "the archive ends {} byte(s) into a file of {}",
                        data.len(),
                        entry.size
                    )),
                    Ok(data) => Ok(data),
                    Err(e) => Err(e.to_string()),
                })
            }
            Layer::Pk3(pack) => {
                let entry = pack.find(path).filter(|entry| !entry.is_dir)?;
                Some(pack.read(entry.id))
            }
            Layer::Folder(root) => {
                let at = loose_file(root, path)?;
                Some(std::fs::read(at).map_err(|e| e.to_string()))
            }
        }
    }
}

/// The loose file at `path` under `root`, whatever the case of its name.
/// A symbolic link is passed over, and so is a file over the size the game
/// takes, as the client does.
fn loose_file(root: &Path, path: &str) -> Option<PathBuf> {
    let mut at = root.to_owned();
    for segment in path_segments(path)? {
        at = std::fs::read_dir(&at)
            .ok()?
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(segment))
                    && entry.file_type().is_ok_and(|kind| !kind.is_symlink())
            })?
            .path();
    }
    let meta = std::fs::metadata(&at).ok()?;
    (meta.is_file() && meta.len() <= MAX_ENTRY_BYTES).then_some(at)
}

/// An archive and what lies over it.
pub(crate) struct Layers {
    /// The highest first; the archive itself is the last.
    layers: Vec<Layer>,
    /// The packs that could not be opened, and why.
    problems: Vec<String>,
}

impl Layers {
    /// Opens the archive at `base` under the `packs`, of which a later one
    /// goes before an earlier one. A pack that cannot be opened is left
    /// out, as the client leaves it out.
    pub(crate) fn open(base: &str, packs: &[String]) -> Result<Layers, DataError> {
        let base = Layer::open(base).map_err(DataError::Open)?;
        let mut layers = Vec::new();
        let mut problems = Vec::new();
        for pack in packs.iter().rev() {
            match Layer::open(pack) {
                Ok(layer) => layers.push(layer),
                Err(why) => problems.push(format!("the pack {pack} was not read: {why}")),
            }
        }
        layers.push(base);
        Ok(Layers { layers, problems })
    }

    /// The packs that could not be opened, and why.
    pub(crate) fn problems(&self) -> &[String] {
        &self.problems
    }

    /// The bytes of the file at `path`, from the highest layer that has
    /// it; `None` when none has.
    pub(crate) fn file(&self, path: &str) -> Result<Option<Vec<u8>>, DataError> {
        self.layers
            .iter()
            .find_map(|layer| layer.file(path))
            .transpose()
            .map_err(|why| DataError::Read {
                file: path.to_owned(),
                why,
            })
    }
}
