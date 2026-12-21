//! Parsing of the HTTP `Range` header for downloads (RFC 9110 §14).
//!
//! Safari needs byte ranges to play video from a URL, and they let a client
//! resume an interrupted download.

/// How to answer a request for a file of a known size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// No usable `Range` header: send the whole file with 200.
    Full,
    /// Send bytes `start..=end` with 206. Always `start <= end < size`.
    Partial { start: u64, end: u64 },
    /// The range starts past the end of the file: answer 416.
    Unsatisfiable,
}

/// Interprets a `Range` header value for a file of `size` bytes.
///
/// Only a single `bytes` range is honoured. Anything malformed, in another
/// unit, or listing several ranges is ignored (the whole file is sent), as
/// the RFC allows.
pub fn parse_range(header: &str, size: u64) -> ByteRange {
    if size == 0 {
        return ByteRange::Full;
    }
    let Some((unit, spec)) = header.trim().split_once('=') else {
        return ByteRange::Full;
    };
    if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return ByteRange::Full;
    };
    let (first, last) = (first.trim(), last.trim());
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());

    if first.is_empty() {
        // Suffix form "-N": the last N bytes.
        if !digits(last) {
            return ByteRange::Full;
        }
        return match last.parse::<u64>() {
            Ok(0) => ByteRange::Unsatisfiable,
            Ok(n) => ByteRange::Partial {
                start: size.saturating_sub(n),
                end: size - 1,
            },
            // More digits than fit in u64: certainly the whole file.
            Err(_) => ByteRange::Partial {
                start: 0,
                end: size - 1,
            },
        };
    }

    if !digits(first) {
        return ByteRange::Full;
    }
    let Ok(start) = first.parse::<u64>() else {
        // Too large for u64, so past the end of any file.
        return ByteRange::Unsatisfiable;
    };
    if start >= size {
        return ByteRange::Unsatisfiable;
    }
    if last.is_empty() {
        return ByteRange::Partial {
            start,
            end: size - 1,
        };
    }
    if !digits(last) {
        return ByteRange::Full;
    }
    match last.parse::<u64>() {
        Ok(end) if end < start => ByteRange::Full,
        Ok(end) => ByteRange::Partial {
            start,
            end: end.min(size - 1),
        },
        Err(_) => ByteRange::Partial {
            start,
            end: size - 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    use super::*;

    #[test]
    fn common_forms() {
        let p = |start, end| ByteRange::Partial { start, end };
        assert_eq!(parse_range("bytes=0-0", 100), p(0, 0));
        assert_eq!(parse_range("bytes=0-1", 100), p(0, 1));
        assert_eq!(parse_range("bytes=10-19", 100), p(10, 19));
        assert_eq!(parse_range("bytes=10-", 100), p(10, 99));
        assert_eq!(parse_range("bytes=90-500", 100), p(90, 99));
        assert_eq!(parse_range("bytes=-10", 100), p(90, 99));
        assert_eq!(parse_range("bytes=-500", 100), p(0, 99));
        assert_eq!(parse_range(" Bytes = 5 - 6 ", 100), p(5, 6));
    }

    #[test]
    fn unsatisfiable_and_ignored() {
        assert_eq!(parse_range("bytes=100-", 100), ByteRange::Unsatisfiable);
        assert_eq!(parse_range("bytes=100-200", 100), ByteRange::Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 100), ByteRange::Unsatisfiable);
        assert_eq!(
            parse_range("bytes=99999999999999999999999-", 100),
            ByteRange::Unsatisfiable
        );
        for ignored in [
            "",
            "bytes",
            "bytes=",
            "bytes=-",
            "bytes=5",
            "bytes=9-5",
            "bytes=a-b",
            "bytes=+5-9",
            "bytes=0-1,5-9",
            "items=0-5",
            "bytes=1-2-3",
        ] {
            assert_eq!(parse_range(ignored, 100), ByteRange::Full, "{ignored:?}");
        }
        assert_eq!(parse_range("bytes=0-10", 0), ByteRange::Full);
    }

    #[test]
    fn random_headers_never_break_the_invariant() {
        const PIECES: &[&str] = &[
            "bytes",
            "Bytes",
            "=",
            "-",
            ",",
            " ",
            "0",
            "1",
            "9",
            "99",
            "100",
            "101",
            "18446744073709551615",
            "18446744073709551616",
            "a",
            "+",
            "\t",
            "é",
        ];
        let mut rng = StdRng::seed_from_u64(7);
        for _ in 0..50_000 {
            let header: String = (0..rng.gen_range(0..8))
                .map(|_| PIECES[rng.gen_range(0..PIECES.len())])
                .collect();
            let size = [0u64, 1, 2, 100, u64::MAX][rng.gen_range(0..5)];
            if let ByteRange::Partial { start, end } = parse_range(&header, size) {
                assert!(
                    start <= end && end < size,
                    "{header:?} size {size}: {start}-{end}"
                );
            }
        }
    }
}
