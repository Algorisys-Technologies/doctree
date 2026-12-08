//! Server-sent events: cuts a byte stream into the `data` of each event.

#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
}

impl Splitter {
    /// The data of each event that `chunk` completes (events with no data are skipped).
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some((len, sep)) = find_event_end(&self.buf) {
            let event: Vec<u8> = self.buf.drain(..len + sep).collect();
            if let Some(data) = data_of(&event[..len]) {
                out.push(data);
            }
        }
        out
    }

    /// The stream closed: the last event, if it was not followed by a blank line.
    pub fn finish(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.buf);
        data_of(&rest).into_iter().collect()
    }
}

fn data_of(event: &[u8]) -> Option<String> {
    let event = String::from_utf8_lossy(event);
    let lines: Vec<&str> = event
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Where the first complete event ends: (its length, the separator's length).
fn find_event_end(buf: &[u8]) -> Option<(usize, usize)> {
    (0..buf.len()).find_map(|i| {
        if buf[i..].starts_with(b"\n\n") {
            Some((i, 2))
        } else if buf[i..].starts_with(b"\r\n\r\n") {
            Some((i, 4))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_events_however_the_bytes_come() {
        let body =
            "event: a\ndata: {\"x\":1}\n\n: comment\n\ndata: one\ndata: two\r\n\r\ndata: last";
        for size in [1, 3, body.len()] {
            let mut s = Splitter::default();
            let mut out: Vec<String> = body
                .as_bytes()
                .chunks(size)
                .flat_map(|c| s.push(c))
                .collect();
            out.extend(s.finish());
            assert_eq!(out, ["{\"x\":1}", "one\ntwo", "last"], "chunks of {size}");
        }
    }
}
