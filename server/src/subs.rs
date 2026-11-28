//! Subtitles: SRT / VTT / ASS -> WebVTT, with Windows-1256 fallback for Persian files.
const CP1256: [char; 128] = [
    '\u{20ac}', '\u{67e}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{679}', '\u{2039}', '\u{152}', '\u{686}', '\u{698}', '\u{688}',
    '\u{6af}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{6a9}', '\u{2122}', '\u{691}', '\u{203a}', '\u{153}', '\u{200c}', '\u{200d}', '\u{6ba}',
    '\u{a0}', '\u{60c}', '\u{a2}', '\u{a3}', '\u{a4}', '\u{a5}', '\u{a6}', '\u{a7}',
    '\u{a8}', '\u{a9}', '\u{6be}', '\u{ab}', '\u{ac}', '\u{ad}', '\u{ae}', '\u{af}',
    '\u{b0}', '\u{b1}', '\u{b2}', '\u{b3}', '\u{b4}', '\u{b5}', '\u{b6}', '\u{b7}',
    '\u{b8}', '\u{b9}', '\u{61b}', '\u{bb}', '\u{bc}', '\u{bd}', '\u{be}', '\u{61f}',
    '\u{6c1}', '\u{621}', '\u{622}', '\u{623}', '\u{624}', '\u{625}', '\u{626}', '\u{627}',
    '\u{628}', '\u{629}', '\u{62a}', '\u{62b}', '\u{62c}', '\u{62d}', '\u{62e}', '\u{62f}',
    '\u{630}', '\u{631}', '\u{632}', '\u{633}', '\u{634}', '\u{635}', '\u{636}', '\u{d7}',
    '\u{637}', '\u{638}', '\u{639}', '\u{63a}', '\u{640}', '\u{641}', '\u{642}', '\u{643}',
    '\u{e0}', '\u{644}', '\u{e2}', '\u{645}', '\u{646}', '\u{647}', '\u{648}', '\u{e7}',
    '\u{e8}', '\u{e9}', '\u{ea}', '\u{eb}', '\u{649}', '\u{64a}', '\u{ee}', '\u{ef}',
    '\u{64b}', '\u{64c}', '\u{64d}', '\u{64e}', '\u{f4}', '\u{64f}', '\u{650}', '\u{f7}',
    '\u{651}', '\u{f9}', '\u{652}', '\u{fb}', '\u{fc}', '\u{200e}', '\u{200f}', '\u{6d2}',
];

pub fn decode(buf: &[u8]) -> String {
    if buf.len() >= 2 && buf[0] == 0xff && buf[1] == 0xfe {
        let u: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if buf.len() >= 2 && buf[0] == 0xfe && buf[1] == 0xff {
        let u: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&u);
    }
    if let Ok(s) = std::str::from_utf8(buf) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    let mut s = String::with_capacity(buf.len());
    for &b in buf {
        if b < 0x80 {
            s.push(b as char);
        } else {
            s.push(CP1256[(b - 0x80) as usize]);
        }
    }
    // Windows-1256 has no Persian yeh/kaf; Persian files use the Arabic letters instead.
    s.replace('\u{064A}', "\u{06CC}").replace('\u{0643}', "\u{06A9}")
}

fn srt_to_vtt(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::from("WEBVTT\n\n");
    let mut first = true;
    for line in text.split('\n') {
        if first && line.trim_start().starts_with("WEBVTT") {
            first = false;
            continue;
        }
        first = false;
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn ass_time(t: &str) -> String {
    // H:MM:SS.cc
    let p: Vec<&str> = t.trim().split(|c| c == ':' || c == '.').collect();
    if p.len() < 4 {
        return "00:00:00.000".into();
    }
    let h: u32 = p[0].parse().unwrap_or(0);
    format!("{:02}:{}:{}.{}0", h, p[1], p[2], p[3].chars().take(2).collect::<String>())
}

fn strip_braces(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn ass_to_vtt(text: &str) -> String {
    let mut out = vec!["WEBVTT".to_string(), String::new()];
    let mut fmt: Option<Vec<String>> = None;
    for line in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let low = line.to_ascii_lowercase();
        if low.starts_with("format:") && fmt.is_none() {
            let f: Vec<String> = line[7..].split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
            if f.iter().any(|x| x == "text") {
                fmt = Some(f);
            }
        } else if low.starts_with("dialogue:") {
            if let Some(f) = &fmt {
                let parts: Vec<&str> = line[9..].split(',').collect();
                if parts.len() < f.len() {
                    continue;
                }
                let text_part = parts[f.len() - 1..].join(",");
                let get = |k: &str| f.iter().position(|x| x == k).and_then(|i| parts.get(i)).map(|s| s.trim()).unwrap_or("");
                let txt = strip_braces(&text_part).replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
                let txt = txt.trim();
                if !txt.is_empty() {
                    out.push(format!("{} --> {}", ass_time(get("start")), ass_time(get("end"))));
                    out.push(txt.to_string());
                    out.push(String::new());
                }
            }
        }
    }
    out.join("\n")
}

pub fn to_vtt(buf: &[u8], name: &str) -> String {
    let text = decode(buf);
    let low = name.to_ascii_lowercase();
    if low.ends_with(".ass") || low.ends_with(".ssa") {
        return ass_to_vtt(&text);
    }
    if text.trim_start().starts_with("WEBVTT") {
        return text;
    }
    srt_to_vtt(&text)
}
