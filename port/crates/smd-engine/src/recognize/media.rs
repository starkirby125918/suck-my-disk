//! Recognize renders without codecs, subprocesses or network access. Even a
//! matching video is only a hint. Its working directory may hold originals.
use super::*;

fn u32_at(bytes: &[u8], start: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(start..start + 4)?.try_into().ok()?,
    ))
}

// Read dimensions only after the container itself has been checked for actions.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let pair = if bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        if bytes.windows(4).any(|w| w == b"eXIf") {
            return None;
        }
        (u32_at(bytes, 16)?, u32_at(bytes, 20)?)
    } else {
        let mut rest = bytes.strip_prefix(b"\xff\xd8")?;
        loop {
            let [0xff, marker, a, b, ..] = *rest else {
                return None;
            };
            let len = u16::from_be_bytes([a, b]) as usize;
            if len < 2 || matches!(marker, 0xe1 | 0xda | 0xd9) {
                return None;
            }
            let segment = rest.get(2..len + 2)?;
            if matches!(marker, 0xc0..=0xc3) {
                let height = u16::from_be_bytes(segment.get(3..5)?.try_into().ok()?);
                let width = u16::from_be_bytes(segment.get(5..7)?.try_into().ok()?);
                break (width.into(), height.into());
            }
            rest = &rest[len + 2..];
        }
    };
    (pair.0 > 0 && pair.1 > 0).then_some(pair)
}

// QuickTime/ISO BMFF atom sizes include their header. Never allocate based on a length field.
fn atoms(mut bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let tag = bytes.get(4..8)?;
        let (header, size) = match u32_at(bytes, 0)? {
            0 => (8, bytes.len()),
            1 => (
                16,
                usize::try_from(u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)).ok()?,
            ),
            size => (8, size as usize),
        };
        let payload = bytes.get(header..size)?;
        bytes = &bytes[size..];
        Some((tag, payload))
    })
}

fn child<'a>(bytes: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    atoms(bytes)
        .find(|(tag, _)| *tag == name)
        .map(|(_, data)| data)
}

fn video_count(bytes: &[u8]) -> Option<u32> {
    let moov = child(bytes, b"moov")?;
    if child(moov, b"mvex").is_some() {
        return None;
    } // fragmented movie
    for (_, track) in atoms(moov).filter(|(tag, _)| *tag == b"trak") {
        let media = child(track, b"mdia")?;
        if child(media, b"hdlr")?.get(8..12)? != b"vide" {
            continue;
        }
        let table = child(child(media, b"minf")?, b"stbl")?;
        let sizes = child(table, b"stsz")?;
        let count = u32_at(sizes, 8)?;
        if u32_at(sizes, 4)? == 0 && (sizes.len() - 12) / 4 < count as usize {
            return None;
        }
        return (count > 0).then_some(count);
    }
    None
}

fn frame_name(path: &Path) -> Option<(&str, usize, String, u64)> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "png") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let prefix = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &stem[prefix.len()..];
    (digits.len() >= 3).then_some((prefix, digits.len(), ext, digits.parse().ok()?))
}

// EXIF can follow image data. A fixed-size header sample can never establish
// that a PNG is free of metadata. Validate chunk boundaries and CRCs through
// IEND. Leave animated images, text metadata and unknown layouts as guidance.
fn plain_png(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = dimensions(bytes.get(..24)?)?;
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    let mut first = true;
    let mut data_len = 0usize;
    let mut zlib_header = [0; 2];
    while !rest.is_empty() {
        let len = u32_at(rest, 0)? as usize;
        if len > rest.len().checked_sub(12)? {
            return None;
        }
        let tag = &rest[4..8];
        let payload = &rest[8..8 + len];
        let mut crc = flate2::Crc::new();
        crc.update(&rest[4..8 + len]);
        if crc.sum() != u32_at(rest, 8 + len)? {
            return None;
        }
        rest = &rest[12 + len..];
        match tag {
            b"IHDR" if first && len == 13 => {
                let valid = matches!(
                    (payload[8], payload[9]),
                    (1 | 2 | 4 | 8 | 16, 0) | (8 | 16, 2 | 4 | 6) | (1 | 2 | 4 | 8, 3)
                );
                if !valid || payload[10..12] != [0, 0] || payload[12] > 1 {
                    return None;
                }
            }
            b"IDAT" if !first => {
                for (at, &b) in payload
                    .iter()
                    .take(2usize.saturating_sub(data_len))
                    .enumerate()
                {
                    zlib_header[data_len + at] = b;
                }
                data_len += payload.len();
            }
            b"IEND" if data_len >= 8 && len == 0 && rest.is_empty() => {
                let [method, flags] = zlib_header;
                return (method & 15 == 8
                    && method >> 4 <= 7
                    && flags & 32 == 0
                    && u16::from_be_bytes(zlib_header).is_multiple_of(31))
                .then_some(size);
            }
            b"PLTE" | b"tRNS" | b"gAMA" | b"sRGB" | b"cHRM" | b"sBIT" | b"pHYs" | b"bKGD"
                if !first && data_len == 0 => {}
            _ => return None,
        }
        first = false;
    }
    None
}

// Accept a single baseline scan. APP1, a second frame/scan, unrecognized
// markers, or trailing content are all reasons to leave the folder alone.
fn plain_jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut rest = bytes.strip_prefix(b"\xff\xd8")?;
    let (mut sof, mut quant, mut huffman) = (false, false, false);
    while let [0xff, marker, a, b, ..] = *rest {
        let len = u16::from_be_bytes([a, b]) as usize;
        if len < 2 || len > rest.len() - 2 {
            return None;
        }
        let segment = &rest[4..2 + len];
        rest = &rest[2 + len..];
        match marker {
            0xe0 | 0xdd => {}
            0xdb if segment.len() >= 65 => quant = true,
            0xc4 if segment.len() >= 18 => huffman = true,
            0xc0 if !sof
                && segment.len() >= 9
                && segment[0] == 8
                && segment.len() == 6 + 3 * usize::from(segment[5]) =>
            {
                sof = true
            }
            0xda if sof
                && quant
                && huffman
                && segment.len() >= 6
                && segment.len() == 4 + 2 * usize::from(segment[0]) =>
            {
                let mut scan = rest.strip_suffix(b"\xff\xd9")?;
                if scan.is_empty() {
                    return None;
                }
                while let Some(at) = scan.iter().position(|&b| b == 0xff) {
                    if !matches!(scan.get(at + 1)?, 0x00 | 0xd0..=0xd7) {
                        return None;
                    }
                    scan = &scan[at + 2..];
                }
                return dimensions(bytes);
            }
            _ => return None,
        }
    }
    None
}

fn verified_frame(ctx: &Context<'_>, node: &Node) -> Option<(u32, u32)> {
    // read_prefix rejects links, changed objects and requests over 8 MiB.
    // Check every byte of every frame one at a time, without decoding pixels.
    let len = usize::try_from(node.logical).ok()?;
    let bytes = ctx.read(node, len)?;
    if bytes.len() != len {
        return None;
    }
    match ext(&node.path).as_str() {
        "png" => plain_png(&bytes),
        "jpg" | "jpeg" => plain_jpeg(&bytes),
        _ => None,
    }
}

struct Sequence<'a> {
    folder: &'a Node,
    count: usize,
    newest: i64,
    mixed: bool,
    verified: bool,
}

fn inspect<'a>(ctx: &Context<'a>, folder: &'a Node, files: &[&'a Node]) -> Option<Sequence<'a>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut images = 0;
    for n in files.iter().copied().filter(|n| !n.is_dir) {
        if matches!(
            ext(&n.path).as_str(),
            "jpg" | "jpeg" | "png" | "webp" | "tif" | "tiff" | "exr" | "dpx" | "bmp" | "tga"
        ) {
            images += 1;
        }
        if let Some((prefix, width, ext, num)) = frame_name(&n.path) {
            groups
                .entry((prefix, width, ext))
                .or_default()
                .push((num, n));
        }
    }
    let ((prefix, _, _), mut frames) = groups.into_iter().max_by_key(|(_, group)| group.len())?;
    let count = frames.len();
    if count < 300
        || count * 10 < images * 9
        || frames
            .iter()
            .fold(0u64, |sum, (_, n)| sum.saturating_add(n.bytes))
            < 50_000_000
    {
        return None;
    }
    frames.sort_unstable_by_key(|(num, _)| *num);
    let mixed = files.len() != count || folder.incomplete;
    let source = prefix.to_ascii_lowercase();
    let camera = ["img", "dsc", "pxl", "dji", "photo"]
        .iter()
        .any(|s| source.starts_with(s));
    let mut size = None;
    let mut seen = HashSet::new();
    // can_act checks Git for the directory and all tracked descendants.
    let verified = !mixed
        && !camera
        && !prefix.chars().any(char::is_control)
        && frames
            .windows(2)
            .all(|p| p[0].0.checked_add(1) == Some(p[1].0))
        && frames
            .iter()
            .all(|(_, n)| !n.incomplete && n.links == 1 && n.id != 0 && seen.insert(n.id))
        && ctx.can_act(folder)
        && frames.iter().all(|(_, n)| {
            let Some(actual) = verified_frame(ctx, n) else {
                return false;
            };
            *size.get_or_insert(actual) == actual
        });
    Some(Sequence {
        folder,
        count,
        newest: frames.iter().map(|(_, n)| n.modified).max()?,
        mixed,
        verified,
    })
}

fn best_video<'a>(
    ctx: &Context<'a>,
    seq: &Sequence<'_>,
    sequences: &[Sequence<'_>],
    cache: &mut HashMap<&'a Path, Option<u32>>,
) -> Option<&'a Node> {
    let parent = seq.folder.path.parent()?;
    let limit = parent
        .ancestors()
        .take(6)
        .position(|p| ctx.project_marker(p))
        .map_or(2, |i| i + 1);
    for scope in parent
        .ancestors()
        .take(limit)
        .take_while(|p| p.starts_with(&ctx.index.root))
    {
        let mut best = None;
        for video in ctx
            .below(scope)
            .filter(|n| !n.is_dir && matches!(ext(&n.path).as_str(), "mp4" | "m4v" | "mov"))
        {
            if video.modified.saturating_add(300) < seq.newest || !ctx.visible(&video.path) {
                continue;
            }
            if video
                .path
                .ancestors()
                .skip(1)
                .take_while(|p| *p != scope)
                .any(|p| ctx.project_marker(p))
            {
                continue;
            }
            // A sibling episode's video cannot be borrowed by this sequence.
            if sequences.iter().any(|other| {
                let Some(owner) = other.folder.path.parent() else {
                    return false;
                };
                owner != scope
                    && owner.starts_with(scope)
                    && !seq.folder.path.starts_with(owner)
                    && video.path.starts_with(owner)
            }) {
                continue;
            }
            let frames = cache
                .entry(&video.path)
                .or_insert_with(|| ctx.read(video, 2 << 20).and_then(|b| video_count(&b)));
            let Some(count) = *frames else {
                continue;
            };
            let diff = (count as usize).abs_diff(seq.count);
            if diff > 3.max(count as usize / 200) {
                continue;
            }
            let key = (diff, std::cmp::Reverse(video.modified));
            if best.is_none_or(|(prev, _)| key < prev) {
                best = Some((key, video));
            }
        }
        if let Some((_, video)) = best {
            return Some(video);
        }
    }
    None
}

pub(super) fn recognize(ctx: &Context<'_>) -> Vec<Thing> {
    let mut candidates = BTreeMap::<_, usize>::new();
    for n in &ctx.index.entries {
        if !n.is_dir
            && frame_name(&n.path).is_some()
            && let Some(p) = n.path.parent()
        {
            *candidates.entry(p).or_default() += 1;
        }
    }
    let seqs: Vec<_> = candidates
        .into_iter()
        .filter(|(p, n)| *n >= 300 && ctx.visible(p))
        .filter_map(|(p, _)| {
            let files = ctx
                .below(p)
                .filter(|n| n.path.parent() == Some(p))
                .collect::<Vec<_>>();
            inspect(ctx, ctx.node(p)?, &files)
        })
        .collect();
    let mut videos = HashMap::new();
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for seq in &seqs {
        let path = &seq.folder.path;
        let scope = path
            .ancestors()
            .skip(1)
            .take(6)
            .take_while(|p| p.starts_with(&ctx.index.root))
            .find(|p| ctx.project_marker(p))
            .or_else(|| {
                path.ancestors()
                    .nth(2)
                    .filter(|p| p.starts_with(&ctx.index.root))
            })
            .unwrap_or(&ctx.index.root);
        let matched = best_video(ctx, seq, &seqs, &mut videos);
        let reason = match matched {
            Some(video) => format!(
                "{} {}",
                ctx.t("帧数接近的视频", "Similar video frame count in"),
                display(&video.path)
            ),
            None => ctx
                .t(
                    "未确认对应的成片，请保留原始素材",
                    "No verified final video. Keep the original images.",
                )
                .to_owned(),
        };
        let mut row = item(
            format!("frames:{}", key(path)),
            format!("{} {}", seq.count, ctx.t("张连续帧", "numbered frames")),
            seq.folder,
            reason,
        );
        if seq.verified {
            // Matching a finished video cannot prove that these frames are
            // reproducible. Even a clean sequence requires a manual choice.
            ctx.trash(&mut row, seq.folder);
            row.warnings.push(ctx.t(
                "仅当已备份原帧且不再需要时才勾选。帧数相近不能证明可以重新渲染。",
                "Select only if the original frames are backed up and no longer needed. A similar frame count cannot prove they can be rendered again."
            ).into());
        } else if seq.mixed {
            row.warnings.push(
                ctx.t(
                    "目录还含其他文件或未完整扫描，请勿整目录删除",
                    "This folder contains other files or is incomplete. Keep the folder intact.",
                )
                .into(),
            );
        } else {
            row.warnings.push(ctx.t(
                "未能逐张核实为同尺寸的纯帧序列，或目录受保护。请保留原件。",
                "Could not verify every frame at the same dimensions, or the folder is protected. Keep the originals."
            ).into());
        }
        groups.entry(scope).or_default().push(row);
    }
    let mut out = groups
        .into_iter()
        .map(|(path, items)| {
            let bytes = items
                .iter()
                .fold(0u64, |sum, i| sum.saturating_add(i.bytes));
            thing(
                "media",
                format!("media:{}", key(path)),
                display(path),
                Some(path),
                bytes,
                items,
            )
        })
        .collect::<Vec<_>>();
    order(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&((8 + data.len()) as u32).to_be_bytes()[..], tag, data].concat()
    }

    fn track(kind: &[u8; 4], count: u32) -> Vec<u8> {
        let handler = atom(b"hdlr", &[&[0; 8][..], kind].concat());
        let sizes = atom(
            b"stsz",
            &[&[0; 4][..], &1u32.to_be_bytes(), &count.to_be_bytes()].concat(),
        );
        let table = atom(b"minf", &atom(b"stbl", &sizes));
        atom(b"trak", &atom(b"mdia", &[handler, table].concat()))
    }

    fn picture(side: u32, late_exif: bool) -> Vec<u8> {
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;
        fn chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
            let mut crc = flate2::Crc::new();
            crc.update(tag);
            crc.update(body);
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(body);
            out.extend_from_slice(&crc.sum().to_be_bytes());
        }
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut header = side.to_be_bytes().repeat(2);
        header.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(&mut bytes, b"IHDR", &header);
        let mut compressor = ZlibEncoder::new(vec![], Compression::none());
        compressor
            .write_all(&vec![0; ((3 * side + 1) * side) as usize])
            .unwrap();
        chunk(&mut bytes, b"IDAT", &compressor.finish().unwrap());
        if late_exif {
            chunk(&mut bytes, b"eXIf", b"II*\0\0\0\0\0");
        }
        chunk(&mut bytes, b"IEND", &[]);
        bytes
    }

    fn sequence(root: &Path, side: u32) -> PathBuf {
        let dir = root.join("scene").join("frames");
        std::fs::create_dir_all(&dir).unwrap();
        let data = picture(side, false);
        for i in 0..300 {
            std::fs::write(dir.join(format!("render{i:04}.png")), &data).unwrap();
        }
        dir
    }

    fn classify(base: &Path, simulate_size: bool) -> Item {
        let mut index =
            smd_platform::index(base, 2, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        if simulate_size {
            // Negative fixtures use small files. Only lift the discovery
            // threshold, retaining real identities, lengths and content.
            for node in &mut index.entries {
                if ext(&node.path) == "png" {
                    node.bytes = 200_000;
                }
            }
        }
        let mut things = recognize(&Context::new(&index, 30, false, false, 1_900_000_000));
        assert_eq!(things.len(), 1);
        let mut rows = things.pop().unwrap().items;
        assert_eq!(rows.len(), 1);
        rows.pop().unwrap()
    }

    fn guide(base: &Path) {
        let row = classify(base, true);
        assert_eq!(row.tier, Tier::Guide);
        assert_eq!(row.action, Action::None);
        assert!(!row.preselected && !row.warnings.is_empty());
    }

    #[test]
    fn pure_sequence_is_manual_trash_even_with_a_nearby_matching_video() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let dir = sequence(base, 256);
        let video = base.join("scene/final.mp4");
        let data = atom(b"moov", &track(b"vide", 300));
        std::fs::write(&video, &data).unwrap();
        let row = classify(base, false);
        assert!(row.reason.contains("final.mp4"));
        assert_eq!(row.tier, Tier::Yours);
        assert!(!row.preselected);
        assert_eq!(
            row.action,
            Action::Trash {
                path: dir.to_str().unwrap().into()
            }
        );
        assert_eq!(row.estimate, 0);
        assert_eq!(std::fs::read(&video).unwrap(), data);
        // The same video beside the frames inside their folder vetoes recycling.
        std::fs::rename(&video, dir.join("final.mp4")).unwrap();
        guide(base);
    }

    #[test]
    fn every_frame_is_checked_including_late_exif_and_unsampled_dimensions() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let dir = sequence(base, 4);
        let special = dir.join("render0007.png");
        let normal = picture(4, false);
        let initial = classify(base, true);
        assert_eq!(initial.tier, Tier::Yours);
        assert!(!initial.preselected);
        fs::write(&special, picture(5, false)).unwrap();
        guide(base);
        fs::write(&special, picture(4, true)).unwrap();
        guide(base);
        fs::write(&special, &normal[..24]).unwrap();
        guide(base);
        fs::File::create(&special)
            .unwrap()
            .set_len((8 << 20) + 1)
            .unwrap();
        guide(base);
        fs::write(&special, &normal).unwrap();
        let link = base.join("link");
        fs::hard_link(&special, &link).unwrap();
        guide(base);
        fs::remove_file(link).unwrap();
        fs::rename(&special, dir.join("render0300.png")).unwrap();
        guide(base);
        let late = picture(256, true);
        assert!(!late[..65536].windows(4).any(|w| w == b"eXIf"));
        assert_eq!(plain_png(&late), None);
        let mut damaged = normal.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert_eq!(plain_png(&damaged), None);
        for i in 0..normal.len() {
            assert_eq!(plain_png(&normal[..i]), None)
        }
    }

    #[test]
    fn jpeg_metadata_after_the_frame_header_or_trailing_data_is_rejected() {
        let mut jpg = b"\xff\xd8\xff\xdb\0\x43\0".to_vec();
        jpg.extend_from_slice(&[1; 64]);
        jpg.extend_from_slice(b"\xff\xc0\0\x0b\x08\0\x08\0\x08\x01\x01\x11\0");
        let after_header = jpg.len();
        jpg.extend_from_slice(b"\xff\xc4\0\x26");
        for table in [0, 16] {
            jpg.extend_from_slice(&[table, 1]);
            jpg.extend_from_slice(&[0; 16]);
        }
        jpg.extend_from_slice(b"\xff\xda\0\x08\x01\x01\0\0\x3f\0\x3f\xff\xd9");
        assert_eq!(plain_jpeg(&jpg), Some((8, 8)));
        for end in 0..jpg.len() {
            assert_eq!(plain_jpeg(&jpg[..end]), None);
        }
        let mut late = jpg.clone();
        late.splice(
            after_header..after_header,
            b"\xff\xe1\0\x08Exif\0\0".iter().copied(),
        );
        assert_eq!(plain_jpeg(&late), None);
        jpg.push(1);
        assert_eq!(plain_jpeg(&jpg), None);
    }

    #[test]
    fn audio_hidden_entries_subdirectories_and_unverifiable_repositories_block_frame_cleanup() {
        use std::fs;
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        let dir = sequence(base, 4);
        for extra in ["voice.mp3", ".keep", "cover.png"] {
            let p = dir.join(extra);
            fs::write(&p, b"original").unwrap();
            guide(base);
            assert_eq!(fs::read(&p).unwrap(), b"original");
            fs::remove_file(p).unwrap();
        }
        for extra in ["sub", ".git", ".ssh"] {
            let p = dir.join(extra);
            fs::create_dir(&p).unwrap();
            guide(base);
            fs::remove_dir(p).unwrap();
        }
        // Git cannot validate this repository. A clean-looking set of frames
        // must still pass the same directory guard as other personal files.
        fs::write(base.join("scene/.git"), b"gitdir: missing").unwrap();
        guide(base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn omitted_symlink_blocks_whole_sequence_action() {
        let temp = tempfile::tempdir().unwrap();
        let dir = sequence(temp.path(), 4);
        std::os::unix::fs::symlink(temp.path(), dir.join("link")).unwrap();
        guide(temp.path());
    }

    #[test]
    fn one_tracked_frame_or_missing_git_blocks_the_entire_sequence() {
        use std::process::{Command, Stdio};
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        sequence(base, 4);
        let repo = base.join("scene");
        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            // An inherited GIT_DIR or index must never escape this fixture.
            for (key, _) in std::env::vars_os() {
                if key
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .starts_with("GIT_")
                {
                    cmd.env_remove(key);
                }
            }
            cmd.current_dir(&repo)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env(
                    "GIT_CONFIG_GLOBAL",
                    if cfg!(windows) { "NUL" } else { "/dev/null" },
                )
                .stdin(Stdio::null())
                .args(args)
                .output()
        };
        match git(&["init", "--quiet", "--template="]) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(repo.join(".git")).unwrap();
            }
            status => {
                assert!(status.unwrap().status.success());
                let frame = "frames/render0007.png";
                assert!(git(&["add", "--", frame]).unwrap().status.success());
                assert!(
                    git(&["ls-files", "--error-unmatch", "--", frame])
                        .unwrap()
                        .status
                        .success()
                );
            }
        }
        guide(base);
    }

    #[test]
    fn video_sample_count_ignores_audio_and_truncated_atoms() {
        let movie = atom(
            b"moov",
            &[track(b"soun", 3000), track(b"vide", 310)].concat(),
        );
        assert_eq!(video_count(&movie), Some(310));
        for end in 0..movie.len() {
            assert_eq!(video_count(&movie[..end]), None);
        }
        assert_eq!(
            video_count(b"\0\0\0\x01moov\xff\xff\xff\xff\xff\xff\xff\xff"),
            None
        );
    }

    #[test]
    fn camera_burst_and_non_sequential_names_are_excluded() {
        let image = b"\xff\xd8\xff\xc0\0\x07\x08\0\x40\0\x80";
        assert_eq!(dimensions(image), Some((128, 64)));
        let photo = [&b"\xff\xd8\xff\xe1\0\x06Exif"[..], &image[2..]].concat();
        assert_eq!(dimensions(&photo), None);
        assert!(frame_name(Path::new("ComfyUI_00001_.png")).is_none());
        assert_eq!(frame_name(Path::new("画面_00001.png")).unwrap().3, 1);
    }

    #[test]
    fn matching_final_in_frame_folder_is_preserved_and_never_lent_to_its_sibling() {
        use std::{fs, sync::atomic::AtomicBool};
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path();
        for folder in ["episode-one/frames", "episode-two/frames"] {
            let dir = base.join(folder);
            fs::create_dir_all(&dir).unwrap();
            for i in 0..300 {
                fs::write(
                    dir.join(format!("{i:04}.png")),
                    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x40\0\0\0\x24",
                )
                .unwrap();
            }
        }
        let video = base.join("episode-one/frames/final.mp4");
        let bytes = atom(b"moov", &track(b"vide", 300));
        fs::write(&video, &bytes).unwrap();
        fs::write(base.join("episode-one/frames/voice.mp3"), b"paid audio").unwrap();
        let mut index = smd_platform::index(base, 2, &AtomicBool::new(false)).unwrap();
        for node in &mut index.entries {
            if ext(&node.path) == "png" {
                node.bytes = 200_000;
            }
        }
        let result = recognize(&Context::new(&index, 30, false, false, 1_800_000_000));
        let rows = result.iter().flat_map(|t| &t.items).collect::<Vec<_>>();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|i| !i.preselected && matches!(i.action, Action::None))
        );
        let matches = rows
            .iter()
            .filter(|i| i.reason.contains("final.mp4"))
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1);
        assert!(!matches[0].warnings.is_empty());
        assert_eq!(fs::read(video).unwrap(), bytes);
    }
}
