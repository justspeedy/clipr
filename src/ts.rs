//! MPEG-TS ring buffer: keeps keyframe-aligned segments of encoded packets.
use std::collections::VecDeque;

pub const PKT: usize = 188;
type Packet = [u8; PKT];

fn pid(p: &[u8]) -> u16 {
    ((p[1] as u16 & 0x1f) << 8) | p[2] as u16
}

fn payload(p: &[u8]) -> Option<&[u8]> {
    if p[3] & 0x10 == 0 {
        return None;
    }
    let start = if p[3] & 0x20 != 0 { 5 + p[4] as usize } else { 4 };
    p.get(start..)
}

/// Adaptation field present, non-empty, random_access_indicator set.
fn is_random_access(p: &[u8]) -> bool {
    p[3] & 0x20 != 0 && p[4] > 0 && p[5] & 0x40 != 0
}

/// Section bytes of a PSI packet (skips pointer field), only on payload unit start.
fn section(p: &[u8]) -> Option<&[u8]> {
    if p[1] & 0x40 == 0 {
        return None;
    }
    let pl = payload(p)?;
    pl.get(1 + *pl.first()? as usize..)
}

fn pat_pmt_pid(p: &[u8]) -> Option<u16> {
    let s = section(p)?;
    // table_id(1) len(2) tsid(2) ver(1) sec(1) last(1) then program_number(2) pid(2)
    let mut i = 8;
    while i + 4 <= s.len() {
        let prog = u16::from_be_bytes([s[i], s[i + 1]]);
        if prog != 0 {
            return Some(((s[i + 2] as u16 & 0x1f) << 8) | s[i + 3] as u16);
        }
        i += 4;
    }
    None
}

fn pmt_video_pid(p: &[u8]) -> Option<u16> {
    let s = section(p)?;
    let sec_len = ((s.get(1)? & 0x0f) as usize) << 8 | *s.get(2)? as usize;
    let end = (3 + sec_len).saturating_sub(4).min(s.len()); // minus CRC
    let info_len = ((s.get(10)? & 0x0f) as usize) << 8 | *s.get(11)? as usize;
    let mut i = 12 + info_len;
    while i + 5 <= end {
        let ty = s[i];
        let es = ((s[i + 1] as u16 & 0x1f) << 8) | s[i + 2] as u16;
        if matches!(ty, 0x01 | 0x02 | 0x1b | 0x24) {
            return Some(es);
        }
        i += 5 + (((s[i + 3] & 0x0f) as usize) << 8 | s[i + 4] as usize);
    }
    None
}

/// Re-aligns an arbitrary byte stream into 188-byte packets.
#[derive(Default)]
pub struct Framer {
    buf: Vec<u8>,
}

impl Framer {
    pub fn feed(&mut self, data: &[u8], mut f: impl FnMut(&Packet)) {
        self.buf.extend_from_slice(data);
        let mut i = 0;
        while i + PKT <= self.buf.len() {
            if self.buf[i] != 0x47 {
                i += 1; // resync
                continue;
            }
            f(self.buf[i..i + PKT].try_into().unwrap());
            i += PKT;
        }
        self.buf.drain(..i);
    }
}

pub struct Ring {
    max_ms: u64,
    pat: Option<Packet>,
    pmt: Option<Packet>,
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    segs: VecDeque<(u64, Vec<u8>)>,
}

impl Ring {
    pub fn new(max_secs: u32) -> Self {
        Self {
            max_ms: max_secs as u64 * 1000,
            pat: None,
            pmt: None,
            pmt_pid: None,
            video_pid: None,
            segs: VecDeque::new(),
        }
    }

    pub fn push(&mut self, p: &Packet, now_ms: u64) {
        let id = pid(p);
        if id == 0 {
            if let Some(pp) = pat_pmt_pid(p) {
                self.pmt_pid = Some(pp);
                self.pat = Some(*p);
            }
        } else if Some(id) == self.pmt_pid {
            if let Some(v) = pmt_video_pid(p) {
                self.video_pid = Some(v);
                self.pmt = Some(*p);
            }
        }
        if Some(id) == self.video_pid && is_random_access(p) {
            self.segs.push_back((now_ms, Vec::with_capacity(256 * 1024)));
            // Drop the oldest segment while the next one alone still covers max_ms.
            while self.segs.len() > 2 && self.segs[1].0 + self.max_ms <= now_ms {
                self.segs.pop_front();
            }
        }
        if let Some((_, seg)) = self.segs.back_mut() {
            seg.extend_from_slice(p);
        }
    }

    /// PAT + PMT + all buffered segments: a self-contained TS starting on a keyframe.
    pub fn snapshot(&self) -> Option<Vec<u8>> {
        let (pat, pmt) = (self.pat?, self.pmt?);
        if self.segs.is_empty() {
            return None;
        }
        let total: usize = self.segs.iter().map(|s| s.1.len()).sum();
        let mut out = Vec::with_capacity(total + 2 * PKT);
        out.extend_from_slice(&pat);
        out.extend_from_slice(&pmt);
        for (_, s) in &self.segs {
            out.extend_from_slice(s);
        }
        Some(out)
    }

    pub fn bytes(&self) -> usize {
        self.segs.iter().map(|s| s.1.capacity()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(pid: u16, pusi: bool, payload: &[u8], rai: bool) -> Packet {
        let mut p = [0xffu8; PKT];
        p[0] = 0x47;
        p[1] = ((pid >> 8) as u8 & 0x1f) | if pusi { 0x40 } else { 0 };
        p[2] = pid as u8;
        let mut i = 4;
        if rai {
            p[3] = 0x30;
            p[4] = 1;
            p[5] = 0x40;
            i = 6;
        } else {
            p[3] = 0x10;
        }
        p[i..i + payload.len()].copy_from_slice(payload);
        p
    }

    fn pat() -> Packet {
        // pointer, table 0, len 13, tsid, ver, sec, last, prog 1 -> pmt 0x1000, crc
        pkt(0, true, &[0, 0x00, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0x00, 0, 0, 0, 0], false)
    }

    fn pmt() -> Packet {
        // prog 1, pcr 0x100, no info, h264 @0x100, aac(0x0f) @0x101, crc
        pkt(
            0x1000,
            true,
            &[0, 0x02, 0xb0, 23, 0, 1, 0xc1, 0, 0, 0xe1, 0x00, 0xf0, 0, 0x1b, 0xe1, 0x00, 0xf0, 0, 0x0f, 0xe1, 0x01, 0xf0, 0, 0, 0, 0, 0],
            false,
        )
    }

    fn ring_with_headers(secs: u32) -> Ring {
        let mut r = Ring::new(secs);
        r.push(&pat(), 0);
        r.push(&pmt(), 0);
        r
    }

    #[test]
    fn parses_psi() {
        assert_eq!(pat_pmt_pid(&pat()), Some(0x1000));
        assert_eq!(pmt_video_pid(&pmt()), Some(0x100));
    }

    #[test]
    fn drops_data_before_first_keyframe() {
        let mut r = ring_with_headers(10);
        r.push(&pkt(0x100, true, &[1], false), 1);
        assert!(r.snapshot().is_none());
        r.push(&pkt(0x100, true, &[2], true), 2);
        r.push(&pkt(0x101, true, &[3], false), 3);
        let s = r.snapshot().unwrap();
        assert_eq!(s.len(), 4 * PKT); // pat, pmt, keyframe, audio
        assert_eq!(&s[..PKT], &pat());
        assert_eq!(&s[PKT..2 * PKT], &pmt());
    }

    #[test]
    fn audio_rai_does_not_split() {
        let mut r = ring_with_headers(10);
        r.push(&pkt(0x100, true, &[], true), 0);
        r.push(&pkt(0x101, true, &[], true), 1);
        assert_eq!(r.segs.len(), 1);
    }

    #[test]
    fn evicts_but_keeps_full_window() {
        let mut r = ring_with_headers(2); // 2 s window, keyframe every second
        for t in 0..=10u64 {
            r.push(&pkt(0x100, true, &[], true), t * 1000);
            r.push(&pkt(0x101, true, &[], false), t * 1000 + 500);
        }
        // newest segment started at 10s; oldest kept must start <= 8s
        assert!(r.segs.front().unwrap().0 <= 8000);
        assert!(r.segs.len() <= 4);
    }

    #[test]
    fn framer_resyncs_and_splits_chunks() {
        let p = pkt(0x100, true, &[9], false);
        let mut data = vec![0x00, 0x12]; // garbage
        data.extend_from_slice(&p);
        data.extend_from_slice(&p);
        let mut f = Framer::default();
        let mut n = 0;
        f.feed(&data[..100], |_| n += 1);
        f.feed(&data[100..], |q| {
            assert_eq!(q, &p);
            n += 1
        });
        assert_eq!(n, 2);
    }
}
