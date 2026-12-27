//! The Tracks section of a video's Properties: its picture, the audio and the subtitles there are
//! to choose between, and its chapters. Read off the UI thread (`vanta_hdr::decode::tracks`), since
//! opening a large file on a slow drive can take a second.

use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use vanta_hdr::decode::{Chapter, HdrFormat, Track};

/// Of more lines than this, so many are shown until the rest are asked for.
const SHOWN: usize = 8;

pub enum Tracks {
    Reading(Receiver<Option<vanta_hdr::decode::Tracks>>),
    /// Each kind with its lines, and the chapters'.
    Read { groups: Vec<(&'static str, Vec<String>)>, chapters: Vec<String> },
    /// Not a video, or nothing ffmpeg reads.
    None,
}

impl Tracks {
    pub fn of(path: &Path) -> Self {
        if !vanta_hdr::decode::is_video(path) || !path.is_file() {
            return Tracks::None;
        }
        let (tx, rx) = channel();
        let path = path.to_path_buf();
        let started = std::thread::Builder::new().name("vx-tracks".into()).spawn(move || {
            let _ = tx.send(vanta_hdr::decode::tracks(&path));
        });
        if started.is_ok() { Tracks::Reading(rx) } else { Tracks::None }
    }

    fn read(t: vanta_hdr::decode::Tracks) -> Self {
        let mut groups: Vec<(&'static str, Vec<String>)> = Vec::new();
        for (name, tracks, line) in [("Video", &t.video, video as fn(&Track) -> String), ("Audio", &t.audio, audio), ("Subtitles", &t.subtitles, subtitle)] {
            if !tracks.is_empty() {
                groups.push((name, tracks.iter().map(line).collect()));
            }
        }
        let long = t.chapters.last().is_some_and(|c| c.start >= 3600.0);
        let chapters = t.chapters.iter().enumerate().map(|(i, c)| chapter(i, c, long)).collect();
        if groups.is_empty() { Tracks::None } else { Tracks::Read { groups, chapters } }
    }

    /// Its rows in the Properties grid.
    pub fn show(&mut self, ui: &mut egui::Ui, stops: &mut crate::stops::Stops, label: egui::Color32, text: egui::Color32, ring: egui::Color32) {
        if let Tracks::Reading(rx) = self {
            match rx.try_recv() {
                Ok(t) => *self = t.map_or(Tracks::None, Tracks::read),
                Err(TryRecvError::Disconnected) => *self = Tracks::None,
                Err(TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        let head = |ui: &mut egui::Ui, name: &str| ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| ui.label(egui::RichText::new(name).color(label)));
        match self {
            Tracks::None => {}
            Tracks::Reading(_) => {
                head(ui, "Tracks");
                ui.label(egui::RichText::new("reading...").color(label));
                ui.end_row();
            }
            Tracks::Read { groups, chapters } => {
                let chapters = Some(("Chapters", &*chapters)).filter(|c| !c.1.is_empty());
                for (name, lines) in groups.iter().map(|(n, l)| (*n, l)).chain(chapters) {
                    head(ui, name);
                    // Chapters are rarely looked at, and often thirty; a disc can have as many
                    // subtitles. No list of its own to scroll: the window's scrolls, for the
                    // keys too.
                    let few = if name == "Chapters" { 0 } else { lines.len().min(SHOWN) };
                    let id = ui.id().with(("tracks-open", name));
                    let open = few == lines.len() || ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
                    ui.vertical(|ui| {
                        if few < lines.len() {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(lines.len().to_string()).color(text));
                                let button = ui.small_button(match (open, few) {
                                    (true, 0) => "Hide",
                                    (true, _) => "Show fewer",
                                    (false, 0) => "Show",
                                    (false, _) => "Show all",
                                });
                                if stops.add(button, ui, ring).clicked() {
                                    ui.data_mut(|d| d.insert_temp(id, !open));
                                }
                            });
                        }
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for l in &lines[..if open { lines.len() } else { few }] {
                            ui.add(egui::Label::new(egui::RichText::new(l).color(text)).wrap().selectable(true));
                        }
                    });
                    ui.end_row();
                }
            }
        }
    }
}

fn video(t: &Track) -> String {
    let mut said = vec![codec(t)];
    said.extend(t.size.map(|(w, h)| format!("{w}x{h}")));
    said.extend(t.hdr.map(hdr));
    // Several are angles, or a trailer: told apart by their names.
    said.extend(Some(t.title.clone()).filter(|s| !s.is_empty()));
    said.join(", ")
}

fn hdr(f: HdrFormat) -> String {
    match f {
        HdrFormat::Hdr10 => "HDR10".into(),
        HdrFormat::Pq => "PQ".into(),
        HdrFormat::Hlg => "HLG".into(),
        HdrFormat::DolbyVision { profile, compatible } => {
            let base = match compatible {
                1 | 6 => " with HDR10",
                2 => " with SDR",
                4 => " with HLG",
                _ => "",
            };
            // Written as the format's own names are: 8.1, 7.6, and 5 which has no second part.
            let part = if compatible == 0 { String::new() } else { format!(".{compatible}") };
            format!("Dolby Vision (profile {profile}{part}){base}")
        }
    }
}

fn audio(t: &Track) -> String {
    let channels = match (t.channels, t.layout.as_str()) {
        (0, _) => String::new(),
        (1, _) => "mono".into(),
        (2, _) => "stereo".into(),
        // "5.1(side)" is 5.1 to everybody who does not mix it.
        (_, l) if l.starts_with(|c: char| c.is_ascii_digit()) => l.split('(').next().unwrap_or(l).to_string(),
        (n, _) => format!("{n} channels"),
    };
    described(t, [codec(t), channels])
}

fn subtitle(t: &Track) -> String {
    described(t, [codec(t), String::new()])
}

/// "English, Dolby Digital Plus, 5.1, "Commentary" (default)".
fn described(t: &Track, what: [String; 2]) -> String {
    let language = language(&t.language);
    let mut said = vec![if language.is_empty() { "Unknown language".to_string() } else { language.clone() }];
    said.extend(what.into_iter().filter(|s| !s.is_empty()));
    // A title that only says the language again says nothing.
    if !t.title.is_empty() && !t.title.eq_ignore_ascii_case(&language) {
        said.push(format!("\"{}\"", t.title));
    }
    let mut marks = Vec::new();
    for (on, name) in [(t.default, "default"), (t.forced, "forced"), (t.hearing_impaired, "SDH"), (t.commentary, "commentary")] {
        if on {
            marks.push(name);
        }
    }
    let line = said.join(", ");
    if marks.is_empty() { line } else { format!("{line} ({})", marks.join(", ")) }
}

fn chapter(i: usize, c: &Chapter, long: bool) -> String {
    let s = c.start.max(0.0) as u64;
    let at = if long { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) };
    let title = if c.title.is_empty() { format!("Chapter {}", i + 1) } else { c.title.clone() };
    format!("{at}  {title}")
}

/// The name people know a codec by; ffmpeg's own for the rest.
fn codec(t: &Track) -> String {
    // What a disc's sound is sold as is in the profile: "DTS-HD MA", "Dolby TrueHD + Dolby Atmos".
    if t.profile.starts_with("DTS") || t.profile.starts_with("Dolby") {
        return t.profile.clone();
    }
    match t.codec.as_str() {
        "h264" => "H.264",
        "hevc" => "HEVC",
        "vvc" => "VVC",
        "av1" => "AV1",
        "vp8" => "VP8",
        "vp9" => "VP9",
        "mpeg4" => "MPEG-4",
        "mpeg2video" => "MPEG-2",
        "mpeg1video" => "MPEG-1",
        "prores" => "ProRes",
        "vc1" => "VC-1",
        "theora" => "Theora",
        "aac" => "AAC",
        "ac3" => "Dolby Digital",
        "eac3" => "Dolby Digital Plus",
        "truehd" => "Dolby TrueHD",
        "dts" => "DTS",
        "flac" => "FLAC",
        "alac" => "ALAC",
        "opus" => "Opus",
        "vorbis" => "Vorbis",
        "mp3" => "MP3",
        "mp2" => "MP2",
        "subrip" => "SRT",
        "ass" | "ssa" => "ASS",
        "hdmv_pgs_subtitle" => "PGS",
        "dvd_subtitle" => "VobSub",
        "dvb_subtitle" => "DVB",
        "mov_text" => "MP4 text",
        "webvtt" => "WebVTT",
        c if c.starts_with("pcm_") => "PCM",
        c => return c.to_string(),
    }
    .to_string()
}

/// A language code's name in English; the code itself when it is not one of these. Empty for a
/// file that does not say.
fn language(code: &str) -> String {
    // ISO 639-1, 639-2 (both forms where there are two), and the name.
    const NAMES: &[(&str, &str, &str, &str)] = &[
        ("ar", "ara", "", "Arabic"), ("bg", "bul", "", "Bulgarian"), ("bn", "ben", "", "Bengali"), ("ca", "cat", "", "Catalan"),
        ("cs", "ces", "cze", "Czech"), ("cy", "cym", "wel", "Welsh"), ("da", "dan", "", "Danish"), ("de", "deu", "ger", "German"),
        ("el", "ell", "gre", "Greek"), ("en", "eng", "", "English"), ("es", "spa", "", "Spanish"), ("et", "est", "", "Estonian"),
        ("eu", "eus", "baq", "Basque"), ("fa", "fas", "per", "Persian"), ("fi", "fin", "", "Finnish"), ("fo", "fao", "", "Faroese"),
        ("fr", "fra", "fre", "French"), ("ga", "gle", "", "Irish"), ("gl", "glg", "", "Galician"), ("he", "heb", "", "Hebrew"),
        ("hi", "hin", "", "Hindi"), ("hr", "hrv", "", "Croatian"), ("hu", "hun", "", "Hungarian"), ("id", "ind", "", "Indonesian"),
        ("is", "isl", "ice", "Icelandic"), ("it", "ita", "", "Italian"), ("ja", "jpn", "", "Japanese"), ("ko", "kor", "", "Korean"),
        ("la", "lat", "", "Latin"), ("lt", "lit", "", "Lithuanian"), ("lv", "lav", "", "Latvian"), ("ms", "msa", "may", "Malay"),
        ("nb", "nob", "", "Norwegian Bokm\u{e5}l"), ("nl", "nld", "dut", "Dutch"), ("nn", "nno", "", "Norwegian Nynorsk"), ("no", "nor", "", "Norwegian"),
        ("pl", "pol", "", "Polish"), ("pt", "por", "", "Portuguese"), ("ro", "ron", "rum", "Romanian"), ("ru", "rus", "", "Russian"),
        ("sk", "slk", "slo", "Slovak"), ("sl", "slv", "", "Slovenian"), ("sr", "srp", "", "Serbian"), ("sv", "swe", "", "Swedish"),
        ("ta", "tam", "", "Tamil"), ("te", "tel", "", "Telugu"), ("th", "tha", "", "Thai"), ("tr", "tur", "", "Turkish"),
        ("uk", "ukr", "", "Ukrainian"), ("vi", "vie", "", "Vietnamese"), ("zh", "zho", "chi", "Chinese"),
    ];
    let code = code.to_ascii_lowercase();
    if matches!(code.as_str(), "" | "und" | "mis" | "zxx") {
        return String::new();
    }
    // "pt-BR": the country stays, as it tells two tracks apart.
    let (main, country) = code.split_once(['-', '_']).map_or((code.as_str(), None), |(m, c)| (m, Some(c)));
    let name = NAMES.iter().find(|(a, b, c, _)| main == *a || main == *b || (!c.is_empty() && main == *c)).map(|n| n.3);
    match (name, country) {
        (Some(n), Some(c)) => format!("{n} ({})", c.to_ascii_uppercase()),
        (Some(n), None) => n.to_string(),
        (None, _) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(codec: &str, language: &str) -> Track {
        Track { codec: codec.into(), language: language.into(), ..Default::default() }
    }

    #[test]
    fn tracks_read_as_people_say_them() {
        let a = Track { channels: 6, layout: "5.1(side)".into(), default: true, title: "English".into(), ..track("eac3", "eng") };
        assert_eq!(audio(&a), "English, Dolby Digital Plus, 5.1 (default)");
        let a = Track { profile: "DTS-HD MA".into(), channels: 8, layout: "7.1".into(), title: "Director".into(), commentary: true, ..track("dts", "ger") };
        assert_eq!(audio(&a), "German, DTS-HD MA, 7.1, \"Director\" (commentary)");
        assert_eq!(audio(&Track { profile: "LC".into(), channels: 2, ..track("aac", "und") }), "Unknown language, AAC, stereo");
        assert_eq!(subtitle(&Track { forced: true, ..track("subrip", "dan") }), "Danish, SRT (forced)");
        assert_eq!(subtitle(&track("hdmv_pgs_subtitle", "pt-BR")), "Portuguese (BR), PGS");
        assert_eq!(subtitle(&track("ass", "tlh")), "tlh, ASS");
        let v = Track { size: Some((3840, 2160)), hdr: Some(HdrFormat::DolbyVision { profile: 8, compatible: 1 }), ..track("hevc", "") };
        assert_eq!(video(&v), "HEVC, 3840x2160, Dolby Vision (profile 8.1) with HDR10");
        assert_eq!(hdr(HdrFormat::DolbyVision { profile: 5, compatible: 0 }), "Dolby Vision (profile 5)");
        assert_eq!(chapter(1, &Chapter { title: String::new(), start: 65.4 }, false), "01:05  Chapter 2");
        assert_eq!(chapter(1, &Chapter { title: "End".into(), start: 3725.0 }, true), "1:02:05  End");
    }

    /// A film in small: two sounds, two subtitles, chapters and HDR10, made by ffmpeg and read
    /// back. Where ffmpeg is not installed there is nothing to read.
    #[test]
    fn a_file_is_read() {
        let dir = std::env::temp_dir().join(format!("vx-tracks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("film.mkv");
        std::fs::write(dir.join("a.srt"), "1\n00:00:00,000 --> 00:00:01,000\nHej\n").unwrap();
        std::fs::write(dir.join("c.txt"), ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=Start\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Slut\n").unwrap();
        let args = "-v error -y -f lavfi -i color=c=gray:s=64x36:d=1:r=10 -f lavfi -i anullsrc=r=48000:cl=5.1:d=1 -f lavfi -i anullsrc=r=48000:cl=stereo:d=1 -i a.srt -i c.txt \
            -map 0 -map 1 -map 2 -map 3 -map 3 -map_chapters 4 -c:v ffv1 -vf setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc -pix_fmt yuv420p10le -c:a:0 ac3 -c:a:1 flac -c:s srt \
            -metadata:s:a:0 language=eng -metadata:s:a:1 language=dan -metadata:s:a:1 title=Kommentar -metadata:s:s:0 language=dan -metadata:s:s:1 language=eng \
            -disposition:a:0 default -disposition:a:1 comment -disposition:s:0 0 -disposition:s:1 forced film.mkv";
        let made = std::process::Command::new("ffmpeg").current_dir(&dir).args(args.split_whitespace()).status();
        if made.is_ok_and(|s| s.success()) {
            let Tracks::Read { groups, chapters } = Tracks::read(vanta_hdr::decode::tracks(&file).unwrap()) else { panic!("nothing read") };
            let of = |name: &str| groups.iter().find(|g| g.0 == name).unwrap().1.clone();
            assert_eq!(of("Video"), ["ffv1, 64x36, HDR10"]);
            assert_eq!(of("Audio"), ["English, Dolby Digital, 5.1 (default)", "Danish, FLAC, stereo, \"Kommentar\" (commentary)"]);
            assert_eq!(of("Subtitles"), ["Danish, SRT", "English, SRT (forced)"]);
            assert_eq!(chapters, ["00:00  Start", "00:00  Slut"]);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
