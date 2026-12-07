//! Just enough of the y-protocols awareness format for the server to clear
//! the cursors of a connection that went away. An update is
//! `varUint(n)` then n × `varUint(client) varUint(clock) varString(json)`,
//! where the JSON `null` means the client left.

/// One entry of an awareness update.
#[derive(Debug, PartialEq, Eq)]
pub struct AwarenessEntry {
    pub client: u64,
    pub clock: u64,
    /// The state was `null`: the client left.
    pub removed: bool,
}

fn read_var(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *bytes.get(*at)?;
        *at += 1;
        value |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn write_var(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// The entries of an awareness update, or None if it is malformed.
pub fn awareness_entries(update: &[u8]) -> Option<Vec<AwarenessEntry>> {
    let mut at = 0;
    let n = read_var(update, &mut at)?;
    let mut out = Vec::with_capacity(n.min(1024) as usize);
    for _ in 0..n {
        let client = read_var(update, &mut at)?;
        let clock = read_var(update, &mut at)?;
        let len = read_var(update, &mut at)? as usize;
        let state = update.get(at..at.checked_add(len)?)?;
        at += len;
        out.push(AwarenessEntry {
            client,
            clock,
            removed: state == b"null",
        });
    }
    Some(out)
}

/// An update saying that each `(client, last clock)` has left.
pub fn awareness_removal(clients: &[(u64, u64)]) -> Vec<u8> {
    let mut out = Vec::new();
    write_var(&mut out, clients.len() as u64);
    for &(client, clock) in clients {
        write_var(&mut out, client);
        write_var(&mut out, clock + 1);
        write_var(&mut out, 4);
        out.extend_from_slice(b"null");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_removal() {
        let bytes = awareness_removal(&[(300, 7), (1, 0)]);
        assert_eq!(
            awareness_entries(&bytes).unwrap(),
            vec![
                AwarenessEntry {
                    client: 300,
                    clock: 8,
                    removed: true
                },
                AwarenessEntry {
                    client: 1,
                    clock: 1,
                    removed: true
                },
            ]
        );
    }

    #[test]
    fn reads_a_y_protocols_update() {
        // encodeAwarenessUpdate for client 5, clock 2, state {"a":1}
        let mut bytes = vec![1, 5, 2, 7];
        bytes.extend_from_slice(br#"{"a":1}"#);
        assert_eq!(
            awareness_entries(&bytes).unwrap(),
            vec![AwarenessEntry {
                client: 5,
                clock: 2,
                removed: false
            }]
        );
        assert!(
            awareness_entries(&bytes[..bytes.len() - 1]).is_none(),
            "truncated"
        );
    }
}
