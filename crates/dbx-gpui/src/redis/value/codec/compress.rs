//! Bounded gzip / zlib / raw deflate decoding (`lib/redis/codec/compression.ts:1-134`, pako 3.0.1 is the
//! reference). Output is counted in 64 KiB chunks the way pako's `Inflate` emits it, so the cap is
//! checked while decoding and a zip bomb is never materialised: peak memory is `cap + chunk + input`.

use std::io::{self, Cursor, Read};

use flate2::bufread::GzDecoder;
use flate2::{Decompress, FlushDecompress, Status};

use super::js::decode_text_lossy_owned;

/// `REDIS_DECOMPRESS_MAX_OUTPUT_BYTES` (`CMP:3`).
pub const DECOMPRESS_MAX_OUTPUT_BYTES: usize = 50 * 1024 * 1024;

/// pako's `Inflate` output chunk (`defaultOptions.chunkSize`).
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Gzip,
    Zlib,
    Deflate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecompressFail {
    Corrupt,
    Limit,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Decompressed {
    pub text: String,
    pub algorithm: Algorithm,
}

// Rule 7: the decompressed text is value data, only its length is printed.
impl std::fmt::Debug for Decompressed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decompressed").field("text_len", &self.text.len()).field("algorithm", &self.algorithm).finish()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DecompressOptions {
    pub max_output_bytes: usize,
    pub algorithm: Option<Algorithm>,
}

impl Default for DecompressOptions {
    fn default() -> Self {
        Self { max_output_bytes: DECOMPRESS_MAX_OUTPUT_BYTES, algorithm: None }
    }
}

/// `isGzipMagic` (`CMP:12`).
pub fn is_gzip_magic(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b
}

/// `decompressRedisValue` (`CMP:99-112`). Empty input is `Corrupt`. A forced algorithm is the only one tried;
/// otherwise gzip when the magic matches, else zlib. Raw deflate is never auto-detected.
pub fn decompress(bytes: &[u8], opts: DecompressOptions) -> Result<Decompressed, DecompressFail> {
    if bytes.is_empty() {
        return Err(DecompressFail::Corrupt);
    }
    let algorithm = opts.algorithm.unwrap_or(if is_gzip_magic(bytes) { Algorithm::Gzip } else { Algorithm::Zlib });
    let output = match algorithm {
        Algorithm::Gzip => inflate_bounded(MultiGzip::new(bytes), opts.max_output_bytes)?,
        Algorithm::Zlib => inflate_bounded(Inflate::new(bytes, true), opts.max_output_bytes)?,
        Algorithm::Deflate => inflate_bounded(Inflate::new(bytes, false), opts.max_output_bytes)?,
    };
    Ok(Decompressed { text: decode_text_lossy_owned(output), algorithm })
}

/// zlib-wrapped or raw deflate over `Decompress`: unlike flate2's `read` decoders it tells a stream that ended from
/// one that ran out of input (`UnexpectedEof`, pako's `Z_BUF_ERROR`). Bytes after the end of the stream are ignored.
struct Inflate<'a> {
    state: Decompress,
    input: &'a [u8],
    done: bool,
}

impl<'a> Inflate<'a> {
    fn new(input: &'a [u8], zlib_header: bool) -> Self {
        Self { state: Decompress::new(zlib_header), input, done: false }
    }
}

impl Read for Inflate<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        loop {
            let (in_before, out_before) = (self.state.total_in(), self.state.total_out());
            let status = self
                .state
                .decompress(self.input, buf, FlushDecompress::None)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let consumed = (self.state.total_in() - in_before) as usize;
            let produced = (self.state.total_out() - out_before) as usize;
            self.input = &self.input[consumed..];
            if status == Status::StreamEnd {
                self.done = true;
                return Ok(produced);
            }
            if produced > 0 {
                return Ok(produced);
            }
            if consumed == 0 {
                // No input left (or none usable) and the stream has not ended: it is cut short.
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}

/// pako's loop (`inflate.ts` `push`): after a gzip member ends, a following byte other than 0 starts the next
/// member (a bad header is then an error); trailing zeros end the stream.
struct MultiGzip<'a> {
    data: &'a [u8],
    pos: usize,
    member: Option<GzDecoder<Cursor<&'a [u8]>>>,
    done: bool,
}

impl<'a> MultiGzip<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0, member: None, done: false }
    }
}

impl Read for MultiGzip<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.done || buf.is_empty() {
                return Ok(0);
            }
            let (data, pos) = (self.data, self.pos);
            let member = self.member.get_or_insert_with(|| GzDecoder::new(Cursor::new(&data[pos..])));
            let read = member.read(buf)?;
            if read > 0 {
                return Ok(read);
            }
            if let Some(finished) = self.member.take() {
                self.pos += finished.into_inner().position() as usize;
            }
            if self.pos >= self.data.len() || self.data[self.pos] == 0 {
                self.done = true;
                return Ok(0);
            }
        }
    }
}

/// Reads `reader` to its end, counting output chunk by chunk like pako: a full 64 KiB chunk that carries the
/// total past `max` is `Limit` at once; at a clean end or a truncation (pako flushes the partial chunk before it
/// reports the missing input) the tail counts too; any other decode error discards the chunk in flight.
fn inflate_bounded(mut reader: impl Read, max: usize) -> Result<Vec<u8>, DecompressFail> {
    let mut out: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let mut filled = 0;
        let mut failure: Option<io::ErrorKind> = None;
        while filled < CHUNK {
            match reader.read(&mut chunk[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    failure = Some(e.kind());
                    break;
                }
            }
        }
        match failure {
            Some(io::ErrorKind::UnexpectedEof) => {
                return Err(if out.len().saturating_add(filled) > max {
                    DecompressFail::Limit
                } else {
                    DecompressFail::Corrupt
                });
            }
            Some(_) => return Err(DecompressFail::Corrupt),
            None => {}
        }
        if out.len().saturating_add(filled) > max {
            return Err(DecompressFail::Limit);
        }
        // Grow by 1.5x, never past `max + CHUNK`: a plain `Vec` doubling would hold up to 2x the cap.
        let need = out.len() + filled;
        if need > out.capacity() {
            let target = (out.capacity() + out.capacity() / 2).max(need).min(max.saturating_add(CHUNK).max(need));
            out.reserve_exact(target - out.len());
        }
        out.extend_from_slice(&chunk[..filled]);
        if filled < CHUNK {
            return Ok(out);
        }
    }
}
