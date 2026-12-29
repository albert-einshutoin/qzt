//! Driver for scripts/bench-disk-qzi.py. Never prints queries or original bytes.
use qzt::reader::take_chunk_decodes;
use qzt::{DiskQzi, QztFileReader, ReadAt, build_disk_qzi};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Instant;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Io {
    bytes: Cell<u64>,
    calls: Cell<u64>,
    deny: Cell<bool>,
}

struct Meter<'a>(RefCell<File>, &'a Io);

impl ReadAt for Meter<'_> {
    fn read_exact_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.1.calls.set(self.1.calls.get() + 1);
        self.1.bytes.set(self.1.bytes.get() + buf.len() as u64);
        assert!(
            !self.1.deny.get(),
            "unexpected source read in index-only phase"
        );
        let mut file = self.0.borrow_mut();
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }
}

impl Io {
    fn take(&self) -> Value {
        json!({"calls":self.calls.take(),"bytes":self.bytes.take()})
    }
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [mode, source, index, expected, work] = args.as_slice() else {
        return Err("use bench-disk-qzi.py".into());
    };
    let expected = expected.to_str().ok_or("invalid QZT digest argument")?;
    let mut file = File::open(source)?;
    let len = file.metadata()?.len();
    let mut hash = blake3::Hasher::new();
    hash.update_reader(&mut file)?;
    assert_eq!(&hash.finalize().to_hex()[..], expected, "wrong QZT digest");
    let body = Io::default();
    let reader = QztFileReader::open_read_at(Meter(RefCell::new(file), &body), len)?;
    let metadata_io = body.take();
    assert_eq!(take_chunk_decodes(), 0);
    if mode == "build" {
        let start = Instant::now();
        let stats = build_disk_qzi(&reader, index)?;
        println!(
            "{}",
            json!({"build_seconds":start.elapsed().as_secs_f64(),"source_bytes":reader.info().original_size,
            "first_boundary":reader.skeleton_details().chunk_entries[1].logical_offset,
            "qzt_blake3":expected,"terms":stats.terms,"postings":stats.postings,"scratch_bytes":stats.scratch_bytes,
            "index_bytes":stats.index_bytes,"build_decodes":take_chunk_decodes(),"source_io":body.take(),"metadata_io":metadata_io})
        );
    } else if mode == "query" {
        let sidecar = File::open(index)?;
        let io = Io::default();
        body.deny.set(true);
        let size = sidecar.metadata()?.len();
        let start = Instant::now();
        let disk = DiskQzi::open_read_at(Meter(RefCell::new(sidecar), &io), size, &reader)?;
        assert_eq!(take_chunk_decodes(), 0);
        let opening =
            json!({"open_us":start.elapsed().as_micros(),"open_io":io.take(),"qzt_io":body.take()});
        let queries: Vec<String> = serde_json::from_reader(io::stdin().lock())?;
        let mut reports = Vec::new();
        for (i, q) in queries.iter().enumerate() {
            let path = Path::new(work).join(i.to_string());
            reports.push(probe(&disk, &reader, &body, &io, q, &path)?);
        }
        println!(
            "{}",
            json!({"opening":opening,"queries":reports,"metadata_io":metadata_io})
        );
    } else {
        return Err("invalid mode".into());
    }
    Ok(())
}

fn probe(
    index: &DiskQzi<Meter<'_>>,
    reader: &QztFileReader<Meter<'_>>,
    body: &Io,
    io: &Io,
    query: &str,
    path: &Path,
) -> Result<Value> {
    body.deny.set(true);
    let first = query.chars().take(3).collect::<String>();
    let postings = index.postings(&first)?;
    let posting_io = io.take();
    let mut posting_us = Vec::new();
    for _ in 0..31 {
        let t = Instant::now();
        let result = index.postings(&first)?;
        posting_us.push(t.elapsed().as_micros());
        assert_eq!(result, postings);
        assert_eq!(io.take(), posting_io);
    }
    let ranges = index.candidates(query)?;
    let index_io = io.take();
    let mut candidate_us = Vec::new();
    for _ in 0..31 {
        let t = Instant::now();
        let result = index.candidates(query)?;
        candidate_us.push(t.elapsed().as_micros());
        assert_eq!(result, ranges);
        assert_eq!(io.take(), index_io);
    }
    let candidate_body = body.take();
    let lookup_decodes = take_chunk_decodes();
    assert_eq!(lookup_decodes, 0);
    body.deny.set(false);
    let max = reader.info().original_size;
    let mut oracle = BufReader::new(File::open(path)?);
    let mut count = 0_u64;
    let mut cursor = 0;
    let decoded = index.visit_matches(reader, query, max, |hit| {
        let pos = hit.logical_offset;
        let mut buf = [0; 8];
        oracle.read_exact(&mut buf).expect("extra verified hit");
        assert_eq!(pos, u64::from_le_bytes(buf));
        while ranges[cursor].logical_offset + 65536 <= pos {
            cursor += 1;
        }
        let r = ranges[cursor];
        assert!(
            r.logical_offset <= pos && pos + hit.byte_length <= r.logical_offset + r.byte_length
        );
        assert!(postings.block_ids.binary_search(&(pos / 65536)).is_ok());
        count += 1;
    })?;
    assert!(oracle.fill_buf()?.is_empty(), "missing verified hit");
    assert_eq!(io.take(), index_io);
    let verified_body = body.take();
    let verified_decodes = take_chunk_decodes();
    assert_eq!(verified_decodes, verified_body["calls"].as_u64().unwrap());
    let mut verified_us = Vec::new();
    for _ in 0..21 {
        let mut n = 0;
        let t = Instant::now();
        let bytes = index.visit_matches(reader, query, max, |_| n += 1)?;
        verified_us.push(t.elapsed().as_micros());
        assert_eq!((count, decoded), (n, bytes));
        assert_eq!(io.take(), index_io);
        assert_eq!(body.take(), verified_body);
        assert_eq!(take_chunk_decodes(), verified_decodes);
    }
    Ok(
        json!({"posting_us":posting_us,"index_only_decodes":lookup_decodes,"verified_decodes":verified_decodes,"posting_ids":postings.block_ids.len(),"posting_io":posting_io,
        "candidate_count":ranges.len(),"candidate_us":candidate_us,"candidate_index_io":index_io,
        "candidate_source_io":candidate_body,"hits":count,"verified_us":verified_us,
        "verified_source_io":verified_body,"verified_decoded_bytes":decoded}),
    )
}
