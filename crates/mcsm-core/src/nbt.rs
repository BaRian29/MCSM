//! Lecture minimale du format NBT de Minecraft (`level.dat`).
//!
//! Juste ce qu'il faut pour décrire un monde (nom, version, graine), avec des limites contre
//! un fichier piégé (imbrication, longueurs annoncées, taille une fois décompressé).

use std::io::Read as _;
use std::path::Path;

use crate::error::{Error, IoContext, Result};
use crate::tr;

/// Taille maximale une fois décompressé (un `level.dat` pèse quelques Kio).
const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Imbrication maximale.
const MAX_DEPTH: usize = 64;
/// Nombre maximal d'éléments lus.
const MAX_NODES: usize = 500_000;

/// Une valeur NBT. Les tableaux numériques ne sont pas recopiés : seule leur longueur compte ici.
#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    /// Longueur d'un tableau d'octets, d'entiers ou d'entiers longs.
    Array(usize),
    String(String),
    List(Vec<Self>),
    Compound(Vec<(String, Self)>),
}

impl Tag {
    /// Valeur au bout d'un chemin de noms dans des composés imbriqués.
    #[must_use]
    pub fn get(&self, path: &[&str]) -> Option<&Self> {
        path.iter().try_fold(self, |tag, name| match tag {
            Self::Compound(fields) => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        })
    }

    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// Entier, quelle que soit sa taille.
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Byte(v) => Some(i64::from(*v)),
            Self::Short(v) => Some(i64::from(*v)),
            Self::Int(v) => Some(i64::from(*v)),
            Self::Long(v) => Some(*v),
            _ => None,
        }
    }
}

/// Lit un fichier NBT compressé en gzip (`level.dat`).
///
/// # Errors
/// Fichier illisible, trop gros une fois décompressé, ou NBT invalide.
pub fn read_gzip(path: &Path) -> Result<Tag> {
    let file = std::fs::File::open(path).at(path)?;
    let mut bytes = Vec::new();
    flate2::read::GzDecoder::new(file)
        .take(MAX_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .at(path)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BYTES {
        return Err(invalid());
    }
    parse(&bytes)
}

fn invalid() -> Error {
    Error::Invalid(tr!("level.dat illisible", "unreadable level.dat").into())
}

/// Lit un NBT non compressé : un composé racine nommé.
///
/// # Errors
/// Données tronquées, type inconnu, longueur négative ou limite dépassée.
pub fn parse(bytes: &[u8]) -> Result<Tag> {
    let mut reader = Reader {
        data: bytes,
        pos: 0,
        nodes: 0,
    };
    if reader.u8()? != 10 {
        return Err(invalid());
    }
    reader.string()?;
    reader.payload(10, 0)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(invalid)?;
        let slice = self.data.get(self.pos..end).ok_or_else(invalid)?;
        self.pos = end;
        Ok(slice)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| invalid())
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(u8::from_be_bytes(self.array()?))
    }

    fn len(&mut self) -> Result<usize> {
        let n = i32::from_be_bytes(self.array()?);
        usize::try_from(n).map_err(|_| invalid())
    }

    fn string(&mut self) -> Result<String> {
        let n = usize::from(u16::from_be_bytes(self.array()?));
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    /// Compte un élément de plus.
    fn node(&mut self) -> Result<()> {
        self.nodes = self.nodes.checked_add(1).ok_or_else(invalid)?;
        if self.nodes > MAX_NODES {
            return Err(invalid());
        }
        Ok(())
    }

    fn payload(&mut self, kind: u8, depth: usize) -> Result<Tag> {
        if depth > MAX_DEPTH {
            return Err(invalid());
        }
        self.node()?;
        let deeper = depth.saturating_add(1);
        Ok(match kind {
            1 => Tag::Byte(i8::from_be_bytes(self.array()?)),
            2 => Tag::Short(i16::from_be_bytes(self.array()?)),
            3 => Tag::Int(i32::from_be_bytes(self.array()?)),
            4 => Tag::Long(i64::from_be_bytes(self.array()?)),
            5 => Tag::Float(f32::from_be_bytes(self.array()?)),
            6 => Tag::Double(f64::from_be_bytes(self.array()?)),
            7 | 11 | 12 => {
                let n = self.len()?;
                let size = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                self.take(n.checked_mul(size).ok_or_else(invalid)?)?;
                Tag::Array(n)
            }
            8 => Tag::String(self.string()?),
            9 => {
                let element = self.u8()?;
                let n = self.len()?;
                if element == 0 {
                    // Liste vide d'éléments sans type : rien à lire, quelle que soit la longueur.
                    return Ok(Tag::List(Vec::new()));
                }
                // Chaque élément occupe au moins un octet : une longueur plus grande que le
                // reste des données est forcément fausse.
                if n > self.data.len().saturating_sub(self.pos) {
                    return Err(invalid());
                }
                let mut items = Vec::new();
                for _ in 0..n {
                    items.push(self.payload(element, deeper)?);
                }
                Tag::List(items)
            }
            10 => {
                let mut fields = Vec::new();
                loop {
                    let child = self.u8()?;
                    if child == 0 {
                        break;
                    }
                    let name = self.string()?;
                    fields.push((name, self.payload(child, deeper)?));
                }
                Tag::Compound(fields)
            }
            _ => return Err(invalid()),
        })
    }
}

/// Ce que `level.dat` dit d'un monde.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LevelInfo {
    pub name: Option<String>,
    /// Version de Minecraft qui l'a enregistré en dernier (`1.21.1`).
    pub version: Option<String>,
    pub data_version: Option<i32>,
    pub seed: Option<i64>,
}

/// Résume un `level.dat` lu par [`read_gzip`].
#[must_use]
pub fn level_info(root: &Tag) -> LevelInfo {
    let data = |path: &[&str]| {
        let mut full = vec!["Data"];
        full.extend_from_slice(path);
        root.get(&full).cloned()
    };
    LevelInfo {
        name: data(&["LevelName"]).and_then(|t| t.as_str().map(str::to_owned)),
        version: data(&["Version", "Name"]).and_then(|t| t.as_str().map(str::to_owned)),
        data_version: data(&["DataVersion"])
            .and_then(|t| t.as_i64())
            .and_then(|v| i32::try_from(v).ok()),
        seed: data(&["WorldGenSettings", "seed"])
            .or_else(|| data(&["RandomSeed"]))
            .and_then(|t| t.as_i64()),
    }
}

/// Graine d'un `world_gen_settings.dat` (Minecraft 26.1 et plus).
#[must_use]
pub fn world_gen_seed(root: &Tag) -> Option<i64> {
    [["data", "seed"].as_slice(), &["seed"]]
        .iter()
        .find_map(|path| root.get(path))
        .and_then(Tag::as_i64)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write as _;

    /// Écrit un NBT de test (le format inverse de la lecture).
    pub fn write(out: &mut Vec<u8>, tag: &Tag) {
        match tag {
            Tag::Byte(v) => out.extend(v.to_be_bytes()),
            Tag::Short(v) => out.extend(v.to_be_bytes()),
            Tag::Int(v) => out.extend(v.to_be_bytes()),
            Tag::Long(v) => out.extend(v.to_be_bytes()),
            Tag::Float(v) => out.extend(v.to_be_bytes()),
            Tag::Double(v) => out.extend(v.to_be_bytes()),
            Tag::Array(n) => {
                out.extend(i32::try_from(*n).unwrap().to_be_bytes());
                out.extend(vec![0u8; *n]);
            }
            Tag::String(s) => {
                out.extend(u16::try_from(s.len()).unwrap().to_be_bytes());
                out.extend(s.as_bytes());
            }
            Tag::List(items) => {
                out.push(items.first().map_or(0, kind));
                out.extend(i32::try_from(items.len()).unwrap().to_be_bytes());
                for item in items {
                    write(out, item);
                }
            }
            Tag::Compound(fields) => {
                for (name, value) in fields {
                    out.push(kind(value));
                    write(out, &Tag::String(name.clone()));
                    write(out, value);
                }
                out.push(0);
            }
        }
    }

    const fn kind(tag: &Tag) -> u8 {
        match tag {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::Array(_) => 7,
            Tag::String(_) => 8,
            Tag::List(_) => 9,
            Tag::Compound(_) => 10,
        }
    }

    /// `level.dat` compressé, comme l'écrit Minecraft.
    pub fn level_dat(name: &str, version: &str, data_version: i32, seed: i64) -> Vec<u8> {
        let root = Tag::Compound(vec![(
            "Data".into(),
            Tag::Compound(vec![
                ("LevelName".into(), Tag::String(name.into())),
                ("DataVersion".into(), Tag::Int(data_version)),
                (
                    "Version".into(),
                    Tag::Compound(vec![("Name".into(), Tag::String(version.into()))]),
                ),
                (
                    "WorldGenSettings".into(),
                    Tag::Compound(vec![("seed".into(), Tag::Long(seed))]),
                ),
                (
                    "ServerBrands".into(),
                    Tag::List(vec![Tag::String("fabric".into())]),
                ),
                ("Seeds".into(), Tag::Array(3)),
            ]),
        )]);
        let mut raw = vec![10];
        write(&mut raw, &Tag::String(String::new()));
        write(&mut raw, &root);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn a_level_dat_gives_its_name_version_and_seed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.dat");
        std::fs::write(&path, level_dat("Mon monde", "1.21.1", 3955, -42)).unwrap();
        let info = level_info(&read_gzip(&path).unwrap());
        assert_eq!(
            info,
            LevelInfo {
                name: Some("Mon monde".into()),
                version: Some("1.21.1".into()),
                data_version: Some(3955),
                seed: Some(-42),
            }
        );
    }

    #[test]
    fn trapped_files_are_refused_without_exhausting_memory() {
        // Imbrication sans fin.
        let mut deep = vec![10, 0, 0];
        for _ in 0..200 {
            deep.extend([10, 0, 1, b'a']);
        }
        assert!(parse(&deep).is_err());
        // Longueurs annoncées énormes ou négatives.
        let mut huge = vec![10, 0, 0, 9, 0, 1, b'l', 3];
        huge.extend(i32::MAX.to_be_bytes());
        assert!(parse(&huge).is_err());
        let mut negative = vec![10, 0, 0, 7, 0, 1, b'a'];
        negative.extend((-1i32).to_be_bytes());
        assert!(parse(&negative).is_err());
        // Tronqué, type inconnu, racine qui n'est pas un composé.
        assert!(parse(&[10, 0, 0, 3, 0, 1, b'x', 0]).is_err());
        assert!(parse(&[10, 0, 0, 42, 0, 1, b'x', 0]).is_err());
        assert!(parse(&[8, 0, 0]).is_err());
        assert!(parse(&[]).is_err());
        // Bombe gzip : des Gio de zéros annoncés dans quelques Kio.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("level.dat");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let zeros = vec![0u8; 1024 * 1024];
        for _ in 0..20 {
            gz.write_all(&zeros).unwrap();
        }
        std::fs::write(&path, gz.finish().unwrap()).unwrap();
        assert!(read_gzip(&path).is_err());
        std::fs::write(&path, b"pas du gzip").unwrap();
        assert!(read_gzip(&path).is_err());
    }
}
