//! Compression d'une archive sur plusieurs cœurs.
//!
//! Un seul fil lit et écrit (un disque dur n'aime pas les lectures simultanées) ; les autres ne
//! font que compresser. Chaque fichier devient une petite archive en mémoire, recopiée telle
//! quelle dans la vraie : le résultat est un zip ordinaire.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufReader, BufWriter, Cursor, Read as _, Write as _};
use std::path::Path;
use std::sync::{Mutex, mpsc};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::{Error, IoContext, Result};
use crate::sync::lock;
use crate::tr;

/// Fichier le plus gros compressé en mémoire. Au-delà, il est compressé au fil de la lecture.
const MAX_IN_MEMORY: u64 = 32 * 1024 * 1024;
/// Octets lus et pas encore écrits, au plus (à un fichier près).
const MAX_PENDING_BYTES: u64 = 96 * 1024 * 1024;
/// Fichiers lus et pas encore écrits, au plus.
const MAX_PENDING_FILES: usize = 256;
/// Fils de compression au plus.
const MAX_WORKERS: usize = 8;
/// Tampons de lecture et d'écriture.
const BUFFER: usize = 1024 * 1024;

type Packed = Result<Vec<u8>>;

struct Job {
    name: String,
    options: SimpleFileOptions,
    data: Vec<u8>,
    done: mpsc::Sender<Packed>,
}

/// Archive en cours d'écriture.
pub(super) struct Packer<'a> {
    zip: ZipWriter<BufWriter<&'a mut File>>,
    dest: &'a Path,
    jobs: mpsc::Sender<Job>,
    pending: VecDeque<(u64, mpsc::Receiver<Packed>)>,
    pending_bytes: u64,
}

/// La moitié des cœurs : le serveur de jeu tourne souvent pendant la sauvegarde.
fn workers() -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    (cores / 2).clamp(1, MAX_WORKERS)
}

/// Écrit dans `out` l'archive remplie par `fill`. `dest` ne sert qu'aux messages d'erreur.
pub(super) fn write(
    out: &mut File,
    dest: &Path,
    fill: impl FnOnce(&mut Packer<'_>) -> Result<()>,
) -> Result<()> {
    let (jobs, queue) = mpsc::channel::<Job>();
    let queue = Mutex::new(queue);
    std::thread::scope(|scope| {
        // Déplacé ici : abandonné à la sortie, même en erreur, ce qui arrête les fils.
        let mut packer = Packer {
            zip: ZipWriter::new(BufWriter::with_capacity(BUFFER, out)),
            dest,
            jobs,
            pending: VecDeque::new(),
            pending_bytes: 0,
        };
        for _ in 0..workers() {
            std::thread::Builder::new()
                .name("mcsm-pack".into())
                .spawn_scoped(scope, || work(&queue))
                .at(dest)?;
        }
        fill(&mut packer)?;
        packer.finish()
    })
}

fn work(queue: &Mutex<mpsc::Receiver<Job>>) {
    loop {
        // Verrou rendu avant de compresser.
        let next = lock(queue).recv();
        let Ok(job) = next else {
            return;
        };
        // Destinataire parti : la sauvegarde a échoué ailleurs.
        let _abandoned = job.done.send(compress(&job.name, job.options, &job.data));
    }
}

fn compress(name: &str, options: SimpleFileOptions, data: &[u8]) -> Packed {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(name, options)?;
    zip.write_all(data).at(Path::new(name))?;
    Ok(zip.finish()?.into_inner())
}

impl Packer<'_> {
    pub(super) fn add_directory(&mut self, name: &str) -> Result<()> {
        self.zip.add_directory(name, SimpleFileOptions::default())?;
        Ok(())
    }

    pub(super) fn add_bytes(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.zip.start_file(name, SimpleFileOptions::default())?;
        self.zip.write_all(data).at(self.dest)
    }

    /// Ajoute `limit` octets au plus de `src` (de taille `size`) et renvoie le nombre lu.
    pub(super) fn add_file(
        &mut self,
        name: &str,
        options: SimpleFileOptions,
        path: &Path,
        src: File,
        (size, limit): (u64, u64),
    ) -> Result<u64> {
        let stored = super::compression_for(path) == CompressionMethod::Stored;
        if stored || size > MAX_IN_MEMORY {
            self.zip.start_file(name, options)?;
            let mut src = BufReader::with_capacity(BUFFER, src.take(limit));
            return std::io::copy(&mut src, &mut self.zip).at(path);
        }
        let mut data = Vec::new();
        src.take(limit).read_to_end(&mut data).at(path)?;
        let read = u64::try_from(data.len()).unwrap_or(u64::MAX);
        while self.pending.len() >= MAX_PENDING_FILES
            || (!self.pending.is_empty()
                && self.pending_bytes.saturating_add(read) > MAX_PENDING_BYTES)
        {
            self.write_next()?;
        }
        let (done, packed) = mpsc::channel();
        let job = Job {
            name: name.to_owned(),
            options,
            data,
            done,
        };
        self.jobs.send(job).map_err(|_| stopped())?;
        self.pending.push_back((read, packed));
        self.pending_bytes = self.pending_bytes.saturating_add(read);
        Ok(read)
    }

    /// Attend le plus ancien fichier en attente et l'écrit.
    fn write_next(&mut self) -> Result<()> {
        let Some((size, packed)) = self.pending.pop_front() else {
            return Ok(());
        };
        let packed = packed.recv().map_err(|_| stopped())??;
        self.pending_bytes = self.pending_bytes.saturating_sub(size);
        let mut packed = ZipArchive::new(Cursor::new(packed))?;
        self.zip.raw_copy_file(packed.by_index_raw(0)?)?;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        while !self.pending.is_empty() {
            self.write_next()?;
        }
        self.zip.finish()?.flush().at(self.dest)
    }
}

/// Un fil de compression s'est arrêté sans répondre : jamais une sauvegarde incomplète.
fn stopped() -> Error {
    Error::Invalid(
        tr!(
            "la compression s'est interrompue",
            "compression stopped unexpectedly"
        )
        .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// Contenu qui se compresse un peu, différent pour chaque graine.
    fn sample(seed: usize, len: usize) -> Vec<u8> {
        (0..len)
            .map(|i| u8::try_from(i.wrapping_mul(seed.wrapping_add(7)) / 13 % 251).unwrap())
            .collect()
    }

    #[test]
    fn a_backup_restores_every_file_identically() {
        let root = tempfile::tempdir().unwrap();
        let server = root.path().join("server");
        let backups = root.path().join("backups");
        std::fs::create_dir_all(server.join("world/region")).unwrap();
        // Plus de fichiers que la file d'attente, un fichier vide, une région, un jar stocké et
        // un fichier trop gros pour la mémoire.
        let mut files: Vec<(String, Vec<u8>)> = (0..MAX_PENDING_FILES + 50)
            .map(|i| (format!("world/{i}.dat"), sample(i, i * 7)))
            .collect();
        files.push(("world/region/r.0.0.mca".into(), sample(3, 3_000_000)));
        files.push(("mods.jar".into(), sample(4, 100_000)));
        let big = usize::try_from(MAX_IN_MEMORY).unwrap() + 10;
        files.push(("world/base.db".into(), sample(5, big)));
        for (name, data) in &files {
            std::fs::write(server.join(name), data).unwrap();
        }
        let private = server.join("world/7.dat");
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();

        let zip = super::super::create(&server, &backups, "srv").unwrap();
        std::fs::remove_dir_all(server.join("world")).unwrap();
        std::fs::remove_file(server.join("mods.jar")).unwrap();
        let done = super::super::restore(&server, &zip, None, u64::MAX).unwrap();

        assert_eq!(done.files, files.len());
        for (name, data) in &files {
            assert!(std::fs::read(server.join(name)).unwrap() == *data, "{name}");
        }
        let mode = private.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn an_error_while_filling_stops_the_workers() {
        let mut file = tempfile::tempfile().unwrap();
        let result = write(&mut file, Path::new("x.zip"), |_| Err(stopped()));
        assert!(result.is_err());
    }
}
