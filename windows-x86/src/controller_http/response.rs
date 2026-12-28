use std::io::{self, BufRead, ErrorKind, Read};

const HEADER_LIMIT: usize = 32 * 1024;

fn line(input: &mut impl BufRead, budget: &mut usize) -> io::Result<String> {
    let mut text = String::new();
    let n = input.take(*budget as u64).read_line(&mut text)?;
    if !text.ends_with("\r\n") {
        return Err(ErrorKind::InvalidData.into());
    }
    *budget -= n;
    text.truncate(n - 2);
    Ok(text)
}

pub(super) fn read(mut input: impl BufRead) -> io::Result<(u16, impl Read)> {
    let mut budget = HEADER_LIMIT;
    let status_line = line(&mut input, &mut budget)?;
    let mut parts = status_line.split_ascii_whitespace();
    if !matches!(parts.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(ErrorKind::InvalidData.into());
    }
    let status = parts.next().and_then(|s| s.parse::<u16>().ok())
        .filter(|s| (100..600).contains(s)).ok_or(ErrorKind::InvalidData)?;
    let mut length = None;
    let mut chunked = false;
    loop {
        let header = line(&mut input, &mut budget)?;
        if header.is_empty() { break; }
        let (name, value) = header.split_once(':').ok_or(ErrorKind::InvalidData)?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || !value.trim().eq_ignore_ascii_case("chunked") {
                return Err(ErrorKind::InvalidData.into());
            }
            chunked = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() { return Err(ErrorKind::InvalidData.into()); }
            length = Some(value.trim().parse::<u64>().map_err(|_| ErrorKind::InvalidData)?);
        }
    }
    if chunked && length.is_some() { return Err(ErrorKind::InvalidData.into()); }
    if matches!(status, 204 | 304) {
        length = Some(0);
        chunked = false;
    }
    Ok((status, Body { input, chunked, remaining: length }))
}

struct Body<R> {
    input: R,
    chunked: bool,
    remaining: Option<u64>,
}

impl<R: BufRead> Body<R> {
    fn next_chunk(&mut self) -> io::Result<()> {
        let mut budget = HEADER_LIMIT;
        if self.remaining.is_some() && !line(&mut self.input, &mut budget)?.is_empty() {
            return Err(ErrorKind::InvalidData.into());
        }
        let header = line(&mut self.input, &mut budget)?;
        let size = header.split(';').next().unwrap_or_default().trim();
        if !size.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ErrorKind::InvalidData.into());
        }
        let size = u64::from_str_radix(size, 16).map_err(|_| ErrorKind::InvalidData)?;
        self.remaining = Some(size);
        if size == 0 {
            while !line(&mut self.input, &mut budget)?.is_empty() {}
            self.chunked = false;
        }
        Ok(())
    }
}

impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        // Never wait for the next chunk header before delivering a live feed's current bytes.
        if self.chunked && self.remaining.unwrap_or(0) == 0 {
            self.next_chunk()?;
        }
        let Some(left) = &mut self.remaining else { return self.input.read(buf) };
        if *left == 0 { return Ok(0); }
        let count = (*left).min(buf.len() as u64) as usize;
        let n = self.input.read(&mut buf[..count])?;
        if n == 0 { return Err(ErrorKind::UnexpectedEof.into()); }
        *left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn chunked_and_length_bodies_read_fully() {
        let (status, mut body) = read(Cursor::new(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n".to_vec(),
        )).unwrap();
        assert_eq!(status, 200);
        let mut text = String::new();
        body.read_to_string(&mut text).unwrap();
        assert_eq!(text, "Wikipedia");

        let (status, mut body) = read(Cursor::new(
            b"HTTP/1.1 204 No Content\r\nContent-Length: 9\r\n\r\nignored!!".to_vec(),
        )).unwrap();
        assert_eq!(status, 204);
        assert_eq!(body.read(&mut [0u8; 4]).unwrap(), 0);
    }
}
