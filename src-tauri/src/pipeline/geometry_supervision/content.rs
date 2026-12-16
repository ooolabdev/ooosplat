//! Windows cache identity when a volume supplies no file USN. Every byte is
//! covered. These private digests never substitute for the official pack SHA.
use sha2::{Digest, Sha256};
use std::{
    fs::File, io, os::windows::fs::FileExt, path::Path, sync::Mutex, thread, time::SystemTime,
};

const PART: u64 = 2 * 1024 * 1024;
const SCRATCH: usize = 512 * 1024;
const MAX_PARTS: usize = 1024;
const MAX_FILES: usize = 64;
type Input<'a> = (&'a Path, u64, SystemTime);

fn parallelism() -> usize {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
    let cpus = thread::available_parallelism().map_or(1, usize::from);
    let (mut process, mut system) = (0, 0);
    // SAFETY: The pseudo-handle is valid and both masks are writable.
    if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) } == 0
        || process == 0
        || process & !system != 0
    {
        return 1;
    }
    cpus.min(process.count_ones() as usize)
}

fn workers(cpus: usize, bytes: u64) -> usize {
    (cpus.saturating_mul(3) / 4)
        .min(12)
        .min(bytes.div_ceil(8 << 20) as usize)
        .max(1)
}

struct Part {
    file: usize,
    offset: u64,
    len: usize,
    digest: [u8; 32],
}

fn hash_parts(files: &[File], parts: &mut [Part], cpus: usize) -> io::Result<()> {
    let count = workers(cpus, parts.iter().map(|p| p.len as u64).sum());
    let queue = Mutex::new(parts.iter_mut());
    let work = || -> io::Result<()> {
        let mut buffer = vec![0; SCRATCH];
        loop {
            let Some(part) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() else {
                return Ok(());
            };
            let mut sha = Sha256::new();
            let mut done = 0;
            while done < part.len {
                let n = (part.len - done).min(buffer.len());
                let n = files[part.file].seek_read(&mut buffer[..n], part.offset + done as u64)?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                sha.update(&buffer[..n]);
                done += n;
            }
            part.digest = sha.finalize().into();
        }
    };
    thread::scope(|scope| {
        let mut handles = Vec::new();
        for _ in 1..count {
            handles.push(thread::Builder::new().spawn_scoped(scope, work)?);
        }
        let result = work();
        for handle in handles {
            handle
                .join()
                .map_err(|_| io::Error::other("Resource digest worker failed"))??;
        }
        result
    })
}

fn check_file(file: &File, input: &Input<'_>) -> io::Result<()> {
    let info = file.metadata()?;
    if !info.is_file() || info.len() != input.1 || info.modified()? != input.2 {
        return Err(io::Error::other(
            "Geometry resources changed during verification",
        ));
    }
    Ok(())
}

pub(super) fn digests(inputs: &[Input<'_>]) -> io::Result<Vec<String>> {
    if inputs.is_empty() {
        return Ok(vec![]);
    }
    batch(inputs, parallelism())
}

fn batch(inputs: &[Input<'_>], cpus: usize) -> io::Result<Vec<String>> {
    let mut result = Vec::with_capacity(inputs.len());
    for group in inputs.chunks(MAX_FILES) {
        let mut roots = Vec::with_capacity(group.len());
        let mut files = Vec::with_capacity(group.len());
        for input in group {
            let file = File::open(input.0)?;
            check_file(&file, input)?;
            files.push(file);
            let mut root = Sha256::new();
            root.update(b"OOOSplat resource chunks v1");
            root.update(input.1.to_le_bytes());
            roots.push(root);
        }
        // Fixed file-relative boundaries and ordered aggregation make this
        // independent of worker count, completion order and batch boundaries.
        let mut parts = Vec::with_capacity(MAX_PARTS);
        let mut flush = |parts: &mut Vec<Part>| -> io::Result<()> {
            if !parts.is_empty() {
                hash_parts(&files, parts, cpus)?;
                for part in parts.drain(..) {
                    roots[part.file].update(part.digest);
                }
            }
            Ok(())
        };
        for (file, &(_, len, _)) in group.iter().enumerate() {
            for offset in (0..len).step_by(PART as usize) {
                parts.push(Part {
                    file,
                    offset,
                    len: (len - offset).min(PART) as usize,
                    digest: [0; 32],
                });
                if parts.len() == MAX_PARTS {
                    flush(&mut parts)?;
                }
            }
        }
        flush(&mut parts)?;
        for (file, input) in files.iter().zip(group) {
            check_file(file, input)?;
        }
        result.extend(roots.into_iter().map(|sha| format!("{:x}", sha.finalize())));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    fn inputs(paths: &[std::path::PathBuf]) -> Vec<Input<'_>> {
        paths
            .iter()
            .map(|p| {
                let m = p.metadata().unwrap();
                (p.as_path(), m.len(), m.modified().unwrap())
            })
            .collect()
    }

    #[test]
    fn resource_batch_limits_threads_and_checks_every_region_in_order() {
        assert_eq!(workers(0, 1 << 30), 1);
        assert_eq!(workers(2, 1 << 30), 1);
        assert_eq!(workers(8, 1 << 30), 6);
        assert_eq!(workers(80, 1 << 30), 12);
        assert_eq!(workers(32, PART), 1);
        let dir = tempfile::tempdir().unwrap();
        let paths = ["large", "second", "empty"].map(|name| dir.path().join(name));
        let bytes: Vec<_> = (0..PART * 6 + 1).map(|n| (n / PART) as u8).collect();
        std::fs::write(&paths[0], &bytes).unwrap();
        std::fs::write(&paths[1], b"second").unwrap();
        std::fs::write(&paths[2], []).unwrap();
        let sample = inputs(&paths);
        let expected = batch(&sample, 1).unwrap();
        let mut root = Sha256::new();
        root.update(b"OOOSplat resource chunks v1");
        root.update((bytes.len() as u64).to_le_bytes());
        for part in bytes.chunks(PART as usize) {
            root.update(Sha256::digest(part));
        }
        assert_eq!(expected[0], format!("{:x}", root.finalize()));
        assert_eq!(expected, batch(&sample, 16).unwrap());
        assert_eq!(expected[0], batch(&sample[..1], 8).unwrap()[0]);
        let alias = dir.path().join("alias");
        std::fs::hard_link(&paths[0], &alias).unwrap();
        for at in [0, PART - 1, PART, PART * 3 + 1, PART * 6] {
            let edit = |value| {
                let mut file = File::options().write(true).open(&alias).unwrap();
                file.seek(SeekFrom::Start(at)).unwrap();
                file.write_all(&[value]).unwrap();
                file.set_modified(sample[0].2).unwrap();
            };
            edit(255);
            let changed = batch(&sample, 16).unwrap();
            assert_ne!(changed[0], expected[0]);
            assert_eq!(&changed[1..], &expected[1..]);
            edit(bytes[at as usize]);
        }
        assert_eq!(expected, batch(&sample, 8).unwrap());
        std::fs::write(&paths[0], b"truncated").unwrap();
        assert!(batch(&sample, 8).is_err());
        assert!(batch(
            &[(
                dir.path().join("absent").as_path(),
                1,
                SystemTime::UNIX_EPOCH
            )],
            8
        )
        .is_err());
    }

    #[test]
    #[ignore = "Uses an explicit private scratch directory for a synthetic 512 MiB cache lookup"]
    fn synthetic_no_journal_cache_read() {
        let private = std::env::var_os("OOOSPLAT_P106_DIGEST_ROOT").unwrap();
        let dir = tempfile::tempdir_in(private).unwrap();
        let mut paths = Vec::new();
        let mut buffer = vec![0x5a_u8; 1 << 20];
        for (i, mib) in [416, 45, 25, 16, 8, 2].into_iter().enumerate() {
            let path = dir.path().join(i.to_string());
            let mut file = File::create_new(&path).unwrap();
            for j in 0..mib {
                buffer[0] = j as u8;
                buffer[1] = i as u8;
                file.write_all(&buffer).unwrap();
            }
            paths.push(path);
        }
        let sample = inputs(&paths);
        let cpus = parallelism();
        let expected = batch(&sample, 1).unwrap();
        eprintln!(
            "synthetic_mib=512 cpus={cpus} workers={}",
            workers(cpus, 512 << 20)
        );
        let read = || super::super::resource_stamps(paths.clone(), |_, _| Ok(None)).unwrap();
        let stamps = read();
        for (stamp, digest) in stamps.iter().zip(expected) {
            assert_eq!(stamp.proof, super::super::ResourceProof::Digest(digest));
        }
        for _ in 0..6 {
            let start = std::time::Instant::now();
            assert_eq!(read(), stamps);
            eprintln!(
                "synthetic_cache_ms={:.2}",
                start.elapsed().as_secs_f64() * 1000.
            );
        }
    }
}
