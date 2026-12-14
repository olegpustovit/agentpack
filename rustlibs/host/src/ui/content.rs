use super::{error, header, with_header, Reply};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::ops::Range;
use tiny_http::{Request, Response};

pub(super) fn serve(
    request: &Request,
    data: Vec<u8>,
    mime: &str,
    cache: &str,
    gzip: bool,
) -> Reply {
    // Go passes a zero modification time and does not set an ETag for UI files.
    let if_match = header(request, "If-Match");
    if !if_match.is_empty() && !wildcard(if_match) {
        return cache_headers(
            encoding(
                with_header(
                    Response::from_data(vec![]).with_status_code(412),
                    "Content-Type",
                    mime,
                ),
                gzip,
            ),
            cache,
        );
    }
    if wildcard(header(request, "If-None-Match")) {
        return cache_headers(
            Response::from_data(vec![])
                .with_data(std::io::Cursor::new(Vec::new()), Some(data.len()))
                .with_status_code(304),
            cache,
        );
    }
    let length = data.len();
    let range = if header(request, "If-Range").is_empty() {
        header(request, "Range")
    } else {
        ""
    };
    let ranges = match ranges(range, length) {
        Ok(ranges) => ranges,
        Err(RangeError::NoOverlap) if length == 0 => Vec::new(),
        Err(error_kind) => {
            let response = match error_kind {
                RangeError::Invalid => error(416, "invalid range\n"),
                RangeError::NoOverlap => with_header(
                    error(416, "invalid range: failed to overlap\n"),
                    "Content-Range",
                    &format!("bytes */{length}"),
                ),
            };
            return with_header(response, "Vary", "Accept-Encoding");
        }
    };
    let response = match ranges.as_slice() {
        [] => with_header(Response::from_data(data), "Content-Type", mime),
        [range] => {
            let response = Response::from_data(data[range.clone()].to_vec()).with_status_code(206);
            let response = with_header(response, "Content-Type", mime);
            with_header(response, "Content-Range", &content_range(range, length))
        }
        _ => multipart(&data, mime, &ranges),
    };
    let response = with_header(
        response.with_chunked_threshold(usize::MAX),
        "Accept-Ranges",
        "bytes",
    );
    cache_headers(encoding(response, gzip), cache)
}

fn cache_headers(response: Reply, cache: &str) -> Reply {
    with_header(
        with_header(response, "Vary", "Accept-Encoding"),
        "Cache-Control",
        cache,
    )
}

fn encoding(response: Reply, gzip: bool) -> Reply {
    if gzip {
        with_header(response, "Content-Encoding", "gzip")
    } else {
        response
    }
}

fn wildcard(mut tags: &str) -> bool {
    loop {
        tags = tags.trim_start_matches([' ', '\t', '\r', '\n']);
        if tags.starts_with('*') {
            return true;
        }
        if let Some(tail) = tags.strip_prefix(',') {
            tags = tail;
            continue;
        }
        let Some(tag) = tags.strip_prefix("W/").unwrap_or(tags).strip_prefix('"') else {
            return false;
        };
        let Some((opaque, tail)) = tag.split_once('"') else {
            return false;
        };
        if opaque.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
            return false;
        }
        tags = tail;
    }
}

#[derive(Debug, PartialEq)]
enum RangeError {
    Invalid,
    NoOverlap,
}

fn ranges(header: &str, size: usize) -> Result<Vec<Range<usize>>, RangeError> {
    if header.is_empty() {
        return Ok(Vec::new());
    }
    let raw = header.strip_prefix("bytes=").ok_or(RangeError::Invalid)?;
    if raw.split(',').count() > 200 {
        return Ok(Vec::new());
    }
    let mut ranges = Vec::new();
    let mut no_overlap = false;
    let mut total = 0usize;
    for item in raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let (start, end) = item.split_once('-').ok_or(RangeError::Invalid)?;
        let (start, end) = (start.trim(), end.trim());
        let parse = |value: &str| {
            value
                .parse::<i64>()
                .ok()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(RangeError::Invalid)
        };
        let range = if start.is_empty() {
            if end.starts_with('-') {
                return Err(RangeError::Invalid);
            }
            size - parse(end)?.min(size)..size
        } else {
            let start = parse(start)?;
            if start >= size {
                no_overlap = true;
                continue;
            }
            let end = if end.is_empty() {
                size
            } else {
                let end = parse(end)?;
                if end < start {
                    return Err(RangeError::Invalid);
                }
                end.min(size - 1) + 1
            };
            start..end
        };
        total = total.saturating_add(range.len());
        ranges.push(range);
    }
    if no_overlap && ranges.is_empty() {
        return Err(RangeError::NoOverlap);
    }
    if total > size {
        ranges.clear();
    }
    Ok(ranges)
}

fn content_range(range: &Range<usize>, size: usize) -> String {
    format!("bytes {}-{}/{size}", range.start, range.end as i128 - 1)
}

fn multipart(data: &[u8], mime: &str, ranges: &[Range<usize>]) -> Reply {
    let boundary: String = Sha256::digest(data)
        .iter()
        .take(30)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut body = Vec::new();
    for range in ranges {
        write!(
            body,
            "--{boundary}\r\nContent-Range: {}\r\nContent-Type: {mime}\r\n\r\n",
            content_range(range, data.len())
        )
        .unwrap();
        body.extend_from_slice(&data[range.clone()]);
        body.extend_from_slice(b"\r\n");
    }
    write!(body, "--{boundary}--\r\n").unwrap();
    with_header(
        Response::from_data(body).with_status_code(206),
        "Content-Type",
        &format!("multipart/byteranges; boundary={boundary}"),
    )
}
