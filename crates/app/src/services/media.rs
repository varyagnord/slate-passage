use std::{
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::{fs, io::AsyncWriteExt, process::Command, time::timeout};
use uuid::Uuid;

use crate::{services::media_quality, state::AppState};

pub const MAX_INPUT: usize = 20 * 1024 * 1024;
const MAX_PIXELS: u64 = 12_000_000;
const MAX_SEQUENCE_PIXELS: u64 = 40_000_000;
const MAX_FRAMES: usize = 120;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    Avif,
    Bmp,
    Tiff,
}

impl Format {
    fn from_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
        if bytes.starts_with(b"\xff\xd8\xff") {
            Ok(Self::Jpeg)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Ok(Self::Png)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Ok(Self::Gif)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            Ok(Self::Webp)
        } else if bytes.get(4..8) == Some(b"ftyp")
            && bytes
                .get(8..12)
                .is_some_and(|brand| matches!(brand, b"avif" | b"avis"))
        {
            Ok(Self::Avif)
        } else if bytes.starts_with(b"BM") {
            Ok(Self::Bmp)
        } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
            Ok(Self::Tiff)
        } else {
            anyhow::bail!("Поддерживаются JPEG, PNG, GIF, WebP, AVIF, BMP и TIFF")
        }
    }

    fn web_extension(self) -> Option<&'static str> {
        (self == Self::Avif).then_some("avif")
    }

    fn magick(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Gif => "GIF",
            Self::Webp => "WEBP",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Avif => "AVIF",
        }
    }

    fn repeat(self, bytes: &[u8]) -> String {
        if self == Self::Gif {
            let signature = b"NETSCAPE2.0\x03\x01";
            if let Some(chunk) = bytes
                .windows(signature.len() + 3)
                .find(|chunk| chunk.starts_with(signature) && chunk[signature.len() + 2] == 0)
            {
                let loops =
                    u16::from_le_bytes([chunk[signature.len()], chunk[signature.len() + 1]]);
                return if loops == 0 {
                    "infinite".into()
                } else {
                    loops.to_string()
                };
            }
        }
        if self == Self::Png
            && let Some(control) = png_animation_control(bytes)
        {
            let plays = u32::from_be_bytes(control);
            return if plays == 0 { "infinite".into() } else { (plays - 1).to_string() };
        }
        if self == Self::Webp {
            let mut chunks = bytes.get(12..).unwrap_or_default();
            while chunks.len() >= 8 {
                let len = u32::from_le_bytes([chunks[4], chunks[5], chunks[6], chunks[7]]) as usize;
                if chunks.get(0..4) == Some(b"ANIM") && len == 6 && chunks.len() >= 14 {
                    let loops = u16::from_le_bytes([chunks[12], chunks[13]]);
                    return if loops == 0 {
                        "infinite".into()
                    } else {
                        (loops - 1).to_string()
                    };
                }
                let Some(next) = chunks.get(8 + len + len % 2..) else {
                    break;
                };
                chunks = next;
            }
        }
        "0".into()
    }
}

fn png_animation_control(bytes: &[u8]) -> Option<[u8; 4]> {
    let mut chunks = bytes.get(8..)?;
    while chunks.len() >= 12 {
        let size = u32::from_be_bytes(chunks[..4].try_into().ok()?) as usize;
        let kind = chunks.get(4..8)?;
        if kind == b"acTL" && size == 8 {
            return chunks.get(12..16)?.try_into().ok();
        }
        if kind == b"IDAT" {
            return None;
        }
        chunks = chunks.get(size.checked_add(12)?..)?;
    }
    None
}

struct Workspace(PathBuf);
impl Workspace {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("miropencart-image-{}", Uuid::new_v4()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Debug)]
struct Frames {
    width: u32,
    height: u32,
    timescale: u32,
    repeat: String,
    delays: Vec<u32>,
}

impl Frames {
    fn duration_ms(&self) -> Option<i32> {
        (self.delays.len() > 1).then(|| {
            let ticks: u64 = self.delays.iter().map(|delay| u64::from(*delay)).sum();
            (ticks * 1000).div_ceil(u64::from(self.timescale)).max(1) as i32
        })
    }

    fn check(&self) -> anyhow::Result<()> {
        let pixels = u64::from(self.width) * u64::from(self.height);
        ensure!(
            pixels > 0
                && pixels <= MAX_PIXELS
                && self.width <= 8192
                && self.height <= 8192
                && !self.delays.is_empty()
                && self.delays.len() <= MAX_FRAMES
                && pixels * self.delays.len() as u64 <= MAX_SEQUENCE_PIXELS
                && (1..=1_000_000).contains(&self.timescale)
                && self
                    .delays
                    .iter()
                    .map(|delay| u64::from(*delay))
                    .sum::<u64>()
                    <= u64::from(self.timescale) * 300,
            "Изображение превышает допустимый размер или длительность"
        );
        Ok(())
    }
}

fn program(file: &str) -> Command {
    let mut command = Command::new(file);
    command.stdin(Stdio::null()).kill_on_drop(true);
    command
}

async fn process(mut command: Command) -> anyhow::Result<String> {
    let output = timeout(Duration::from_secs(100), command.output())
        .await
        .context("Превышено время обработки изображения")?
        .context("Команда обработки изображений недоступна")?;
    ensure!(
        output.status.success(),
        "Не удалось декодировать или перекодировать изображение"
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn magick() -> Command {
    let binary = if Path::new("/usr/bin/magick").is_file() {
        "magick"
    } else {
        "convert"
    };
    let mut command = program(binary);
    command.args([
        "-limit",
        "memory",
        "180MiB",
        "-limit",
        "map",
        "256MiB",
        "-limit",
        "disk",
        "360MiB",
        "-limit",
        "thread",
        "2",
        "-limit",
        "time",
        "90",
        "-limit",
        "width",
        "8192",
        "-limit",
        "height",
        "8192",
        "-limit",
        "list-length",
        "120",
    ]);
    command
}

fn avifdec() -> Command {
    let mut process = program("avifdec");
    process.args([
        "--jobs",
        "2",
        "--size-limit",
        "12000000",
        "--dimension-limit",
        "8192",
    ]);
    process
}

async fn inspect(path: &Path) -> anyhow::Result<Frames> {
    inspect_avif(path, false).await
}

async fn inspect_avif(path: &Path, screenshot: bool) -> anyhow::Result<Frames> {
    let mut command = avifdec();
    command.arg("--info").arg(path);
    let output = process(command).await?;
    if screenshot {
        for tag in ["Exif Metadata","XMP Metadata"] {
            ensure!(output.lines().any(|line|line.contains(tag) && line.trim_end().ends_with(": Absent")), "metadata not permitted");
        }
    }
    let size = output
        .lines()
        .find(|line| line.contains("Resolution"))
        .and_then(|line| line.split_once(':'))
        .and_then(|(_, size)| size.trim().split_once('x'))
        .context("Не удалось прочитать размер AVIF")?;
    let (width, height) = (size.0.parse()?, size.1.parse()?);
    let timescale = output
        .lines()
        .find(|line| line.contains("timescales per second"))
        .and_then(|line| {
            line.split_whitespace()
                .find_map(|part| part.parse::<u32>().ok())
        })
        .unwrap_or(1);
    let frames: Vec<u32> = output
        .lines()
        .filter_map(|line| line.split_once("[duration "))
        .filter_map(|(_, text)| text.split_once('('))
        .filter_map(|(_, text)| text.split_once(' '))
        .filter_map(|(value, _)| value.parse::<u32>().ok())
        .collect();
    let repeat = output
        .lines()
        .find(|line| line.contains("Repeat Count"))
        .and_then(|line| line.split_once(':'))
        .map(|(_, value)| value.trim().to_ascii_lowercase())
        .filter(|value| value == "infinite" || value.parse::<u32>().is_ok())
        .unwrap_or("0".into());
    let delays = if frames.is_empty() { vec![1] } else { frames };
    let metadata = Frames {
        width,
        height,
        timescale,
        repeat,
        delays,
    };
    metadata.check()?;
    Ok(metadata)
}

fn frame(root: &Path, index: usize) -> PathBuf {
    root.join(format!("frame-{index:03}.png"))
}

async fn decode(path: &Path, frame_index: usize, output: &Path) -> anyhow::Result<()> {
    let mut command = avifdec();
    command
        .args(["--index", &frame_index.to_string(), "--depth", "8"])
        .arg(path)
        .arg(output);
    process(command).await?;
    Ok(())
}

async fn normalize(root: &Path, bytes: &[u8], format: Format) -> anyhow::Result<Frames> {
    let input = root.join(if format == Format::Avif {
        "upload.avif"
    } else {
        "upload"
    });
    fs::write(&input, bytes).await?;
    if format == Format::Avif {
        let metadata = inspect(&input).await?;
        for index in 0..metadata.delays.len() {
            let decoded = root.join("avif-input.png");
            let _ = fs::remove_file(&decoded).await;
            decode(&input, index, &decoded).await?;
            let mut command = magick();
            command
                .arg(&decoded)
                .args(["-auto-orient", "-colorspace", "sRGB", "-strip"])
                .arg(format!("PNG32:{}", frame(root, index).display()));
            process(command).await?;
        }
        return Ok(metadata);
    }
    let png_animation = format == Format::Png && png_animation_control(bytes).is_some();
    let coder = if png_animation {
        "APNG"
    } else {
        format.magick()
    };
    let mut command = magick();
    command
        .env("MAGICK_TEMPORARY_PATH", root)
        .arg(format!("{coder}:{}", input.display()))
        .args([
            "-coalesce",
            "-auto-orient",
            "-colorspace",
            "sRGB",
            "-strip",
            "-format",
            "%w,%h,%T\n",
            "-write",
            "info:",
        ])
        .arg(format!("PNG32:{}/frame-%03d.png", root.display()));
    let output = process(command).await?;
    let rows = output
        .lines()
        .map(|line| {
            let values = line
                .split(',')
                .map(str::parse::<u32>)
                .collect::<Result<Vec<_>, _>>()?;
            <[u32; 3]>::try_from(values)
                .ok()
                .context("Неверные данные кадра")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let [width, height, _] = *rows.first().context("Изображение не содержит кадра")?;
    ensure!(
        rows.iter().all(|row| row[0] == width && row[1] == height),
        "Кадры не выровнены"
    );
    ensure!(
        rows.len() == 1 || matches!(format, Format::Gif | Format::Webp) || png_animation,
        "Многостраничный документ нельзя публиковать как одно изображение"
    );
    if png_animation {
        ensure!(rows.len() > 1, "Не удалось прочитать анимацию PNG");
    }
    let metadata = Frames {
        width,
        height,
        timescale: 100,
        repeat: format.repeat(bytes),
        delays: rows.iter().map(|row| row[2].max(1)).collect(),
    };
    metadata.check()?;
    Ok(metadata)
}

async fn encode(
    root: &Path,
    metadata: &Frames,
    quality: u8,
    chroma: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let mut command = program("avifenc");
    command.args([
        "--jobs",
        "2",
        "--codec",
        "aom",
        "--speed",
        "2",
        "--qalpha",
        "100",
        "--cicp",
        if quality == 100 { "1/13/0" } else { "1/13/6" },
    ]);
    if quality == 100 {
        command.arg("--lossless");
    } else {
        command.args([
            "--qcolor",
            &quality.to_string(),
            "--yuv",
            chroma,
        ]);
    }
    let animated = metadata.delays.len() > 1;
    if animated {
        command.args([
            "--timescale",
            &metadata.timescale.to_string(),
            "--repetition-count",
            &metadata.repeat,
        ]);
    }
    for (index, delay) in metadata.delays.iter().enumerate() {
        if animated {
            command.args(["--duration", &delay.to_string()]);
        }
        command.arg(frame(root, index));
    }
    command.arg(path);
    process(command).await?;
    Ok(())
}

async fn verified(
    root: &Path,
    path: &Path,
    metadata: &Frames,
    threshold: f64,
) -> anyhow::Result<Option<f64>> {
    let actual = inspect(path).await?;
    ensure!(
        actual.width == metadata.width
            && actual.height == metadata.height
            && actual.delays.len() == metadata.delays.len(),
        "Размер или количество кадров изменилось"
    );
    if actual.delays.len() > 1 {
        ensure!(
            actual.repeat == metadata.repeat
                && actual
                    .delays
                    .iter()
                    .zip(&metadata.delays)
                    .all(|(&a, &b)| u64::from(a) * u64::from(metadata.timescale)
                        == u64::from(b) * u64::from(actual.timescale)),
            "Тайминг анимации изменился"
        );
    }
    let mut score: f64 = 100.0;
    for index in 0..metadata.delays.len() {
        let decoded = root.join("verification.png");
        let _ = fs::remove_file(&decoded).await;
        decode(path, index, &decoded).await?;
        let original = frame(root, index);
        let quality =
            tokio::task::spawn_blocking(move || media_quality::compare(&original, &decoded))
                .await??;
        if !quality.alpha_exact || quality.score < threshold {
            return Ok(None);
        }
        score = score.min(quality.score);
        fs::remove_file(root.join("verification.png")).await?;
    }
    Ok(Some(score))
}

async fn encode_ffmpeg(root: &Path, quality: u8, destination: &Path) -> anyhow::Result<()> {
    let mut command = program("ffmpeg");
    command.args(["-nostdin", "-v", "error", "-filter_threads", "1", "-i"])
        .arg(frame(root, 0))
        .args([
            "-vf", "scale=out_color_matrix=bt601:out_range=full", "-frames:v", "1",
            "-c:v", "libaom-av1", "-cpu-used", "2", "-still-picture", "1", "-b:v", "0",
            "-crf", &quality.to_string(), "-pix_fmt", "yuv444p", "-threads", "2",
            "-color_range", "pc", "-colorspace", "smpte170m", "-color_primaries", "bt709",
            "-color_trc", "iec61966-2-1", "-an",
        ])
        .arg(destination);
    process(command).await?;
    Ok(())
}

pub fn image_url(id: Uuid, extension: &str) -> String {
    format!("/media/images/{id}.{extension}")
}

pub fn poster_url(id: Uuid) -> String {
    format!("/media/images/{id}-poster.avif")
}

pub fn poster_location(path: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(path.strip_prefix("/media/images/")?.strip_suffix("-poster.avif")?).ok()?;
    (path == poster_url(id)).then_some(id)
}

// Never overwrite an immutable URL, including concurrent backfills.
async fn publish_variant(pending: &Path, target: std::path::PathBuf) -> std::io::Result<()> {
    match fs::hard_link(pending, &target).await {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read(pending).await? != fs::read(target).await? { return Err(e); }
        }
        Err(e) => return Err(e),
    }
    fs::remove_file(pending).await
}

async fn make_poster(root: &Path, directory: &Path, id: Uuid) -> anyhow::Result<()> {
    let resized = root.join("poster.png");
    let result = root.join("poster.avif");
    let mut resize = magick();
    resize.arg(frame(root, 0)).args(["-resize", "768x576>", "-strip"]).arg(&resized);
    process(resize).await?;
    let mut encode = program("avifenc");
    encode.args(["--jobs", "2", "--speed", "6", "--qcolor", "75", "--qalpha", "100", "--yuv", "444"])
        .arg(&resized).arg(&result);
    process(encode).await?;
    let pending = directory.join(format!(".{id}-{}.pending", Uuid::new_v4()));
    let publish = async {
        fs::copy(result, &pending).await?;
        publish_variant(&pending, directory.join(format!("{id}-poster.avif"))).await
    }.await;
    if publish.is_err() { let _ = fs::remove_file(pending).await; }
    publish?;
    Ok(())
}

pub(crate) async fn read_media_source(state: &AppState, rel_name: &str) -> anyhow::Result<Vec<u8>> {
    let local = state.config.media_dir.join("images").join(rel_name);
    if let Ok(bytes) = fs::read(&local).await {
        return Ok(bytes);
    }
    for (target, obj_key) in crate::services::storage_hub::synced_media_targets(state, rel_name).await {
        if let Ok((bytes, _)) = crate::services::storage_hub::s3_get_bytes(&target, &obj_key).await {
            return Ok(bytes);
        }
    }
    anyhow::bail!("Исходное изображение {rel_name} недоступно ни на диске, ни в S3")
}

pub async fn backfill_posters(state: AppState) {
    let rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,extension FROM media_images WHERE frame_count>1 AND NOT poster_ready",
    ).fetch_all(&state.db).await;
    let directory = state.config.media_dir.join("images");
    for (id, extension) in rows.unwrap_or_default() {
        let _slot = state.priority.admit().await;
        let result = async {
            let _slot = state.media_jobs.acquire().await?;
            let root = Workspace::new()?;
            let bytes = read_media_source(&state, &format!("{id}.{extension}")).await?;
            ensure!(bytes.len() <= MAX_INPUT, "Изображение слишком велико");
            let metadata = normalize(&root.0, &bytes, Format::from_bytes(&bytes)?).await?;
            make_poster(&root.0, &directory, id).await?;
            sqlx::query("UPDATE media_images SET poster_ready=true,duration_ms=$2 WHERE id=$1")
                .bind(id).bind(metadata.duration_ms()).execute(&state.db).await?;
            crate::services::storage_hub::enqueue_media_files(&state, id, &[format!("{id}-poster.avif")]).await;
            Ok::<_, anyhow::Error>(())
        }.await;
        if let Err(error) = result { tracing::warn!(%id, %error, "Не удалось подготовить постер"); }
    }
}

pub fn catalog_preview_url(id: Uuid, width: u32) -> String {
    format!("/media/images/{id}-card-{width}.avif")
}

pub fn catalog_preview_location(path: &str) -> Option<(Uuid, u32)> {
    let (id, suffix) = path.strip_prefix("/media/images/")?.split_once("-card-")?;
    let id = Uuid::parse_str(id).ok()?;
    let width = match suffix {
        "216.avif" => 216,
        "324.avif" => 324,
        "480.avif" => 480,
        "832.avif" => 832,
        _ => return None,
    };
    (path == catalog_preview_url(id, width)).then_some((id,width))
}

async fn make_catalog_variant(root: &Path, directory: &Path, id: Uuid, width: u32, original_size: i64) -> anyhow::Result<bool> {
    let reference = root.join("card-reference.png");
    let mut resize = magick();
    resize.arg(frame(root,0)).args(["-resize",&format!("{width}x"),"-strip"]).arg(&reference);
    process(resize).await?;
    for quality in if width <= 324 {[65,82,95]} else {[82,90,95]} {
        let candidate = root.join(format!("card-{width}-{quality}.avif"));
        let decoded = root.join(format!("card-{width}-{quality}.png"));
        let mut encode = program("avifenc");
        encode.args(["--jobs","2","--speed","6","--qcolor",&quality.to_string(),"--qalpha","100","--yuv","444"])
            .arg(&reference).arg(&candidate);
        process(encode).await?;
        if fs::metadata(&candidate).await?.len() * 100 >= original_size as u64 * 85 {
            return Ok(false);
        }
        let mut decode = program("avifdec");
        decode.args(["-j","2"]).arg(&candidate).arg(&decoded);
        process(decode).await?;
        let expected = reference.clone();
        let quality = tokio::task::spawn_blocking(move || media_quality::compare(&expected,&decoded)).await??;
        if quality.score < 90.0 || !quality.alpha_exact {
            continue;
        }
        let pending = directory.join(format!(".{id}-card-{}.pending",Uuid::new_v4()));
        let result = async {
            fs::copy(candidate,&pending).await?;
            publish_variant(&pending,directory.join(format!("{id}-card-{width}.avif"))).await
        }.await;
        if result.is_err() { let _ = fs::remove_file(pending).await; }
        result?;
        return Ok(true);
    }
    Ok(false)
}

async fn make_filmstrip(root: &Path, directory: &Path, id: Uuid, width: u32, size: i64) -> anyhow::Result<Vec<i32>> {
    let mut available = Vec::new();
    for target in [216, 324] {
        if width > target && make_catalog_variant(root,directory,id,target,size).await? {
            available.push(target as i32);
        }
    }
    Ok(available)
}

pub async fn backfill_filmstrips(state: AppState) {
    let directory = state.config.media_dir.join("images");
    let mut after = Uuid::nil();
    loop {
        let rows = sqlx::query_as::<_, (Uuid,String,i64)>(
            "SELECT id,extension,size_bytes FROM media_images WHERE filmstrip_widths IS NULL AND id>$1 AND width>216 ORDER BY id LIMIT 32"
        ).bind(after).fetch_all(&state.db).await;
        let rows = match rows { Ok(rows) => rows, Err(error) => {tracing::warn!(%error,"Filmstrip backfill query failed");return;} };
        if rows.is_empty() {return;}
        for (id,ext,size) in rows {
            let _slot = state.priority.admit().await;
            after = id;
            let result = async {
                let _slot = state.media_jobs.acquire().await?;
                let root = Workspace::new()?;
                let bytes = read_media_source(&state, &format!("{id}.{ext}")).await?;
                ensure!(bytes.len() <= MAX_INPUT, "Изображение слишком велико");
                let info = normalize(&root.0,&bytes,Format::from_bytes(&bytes)?).await?;
                let widths = make_filmstrip(&root.0,&directory,id,info.width,size).await?;
                let names: Vec<String> = widths.iter().map(|w| format!("{id}-card-{w}.avif")).collect();
                sqlx::query("UPDATE media_images SET filmstrip_widths=$2 WHERE id=$1")
                    .bind(id).bind(widths).execute(&state.db).await?;
                crate::services::storage_hub::enqueue_media_files(&state, id, &names).await;
                Ok::<_,anyhow::Error>(())
            }.await;
            if let Err(error) = result {tracing::warn!(%id,%error,"Filmstrip generation failed");}
        }
    }
}

async fn make_catalog_variants(root: &Path, directory: &Path, id: Uuid, width: u32, size: i64, frames: usize) -> anyhow::Result<(bool,bool)> {
    if size < 65_536 || frames != 1 {
        return Ok((false,false));
    }
    let small = width > 480 && make_catalog_variant(root,directory,id,480,size).await?;
    let large = width > 832 && make_catalog_variant(root,directory,id,832,size).await?;
    Ok((small,large))
}

pub async fn backfill_catalog_variants(state: AppState) {
    let rows = sqlx::query_as::<_, (Uuid,String,i64)>(
        "SELECT id,extension,size_bytes FROM media_images
         WHERE NOT catalog_preview_checked AND frame_count=1 AND width>480 AND size_bytes>=65536
         ORDER BY created_at DESC LIMIT 100",
    ).fetch_all(&state.db).await;
    let directory = state.config.media_dir.join("images");
    for (id,extension,size) in rows.unwrap_or_default() {
        let _slot = state.priority.admit().await;
        let result = async {
            let _slot = state.media_jobs.acquire().await?;
            let root = Workspace::new()?;
            let bytes = read_media_source(&state, &format!("{id}.{extension}")).await?;
            ensure!(bytes.len() <= MAX_INPUT, "Изображение слишком велико");
            let metadata = normalize(&root.0,&bytes,Format::from_bytes(&bytes)?).await?;
            let (small,large) = make_catalog_variants(&root.0,&directory,id,metadata.width,size,metadata.delays.len()).await?;
            sqlx::query("UPDATE media_images SET catalog_preview_checked=true,catalog_preview_480=$2,catalog_preview_832=$3 WHERE id=$1")
                .bind(id).bind(small).bind(large).execute(&state.db).await?;
            let mut names = Vec::new();
            if small { names.push(format!("{id}-card-480.avif")); }
            if large { names.push(format!("{id}-card-832.avif")); }
            crate::services::storage_hub::enqueue_media_files(&state, id, &names).await;
            Ok::<_,anyhow::Error>(())
        }.await;
        if let Err(error)=result { tracing::warn!(%id,%error,"Не удалось подготовить превью каталога"); }
    }
}

pub fn social_preview_url(id: Uuid) -> String {
    format!("/media/images/{id}-social.avif")
}

pub fn social_preview_location(path: &str) -> Option<Uuid> {
    let id = Uuid::parse_str(path.strip_prefix("/media/images/")?.strip_suffix("-social.avif")?).ok()?;
    (path == social_preview_url(id)).then_some(id)
}

async fn encode_still(source: &Path, result: &Path) -> anyhow::Result<()> {
    let mut encode = program("avifenc");
    encode.args(["--jobs","2","--speed","6","--qcolor","80","--qalpha","100","--yuv","444"])
        .arg(source).arg(result);
    process(encode).await?;
    Ok(())
}

pub async fn private_preview(state: &AppState, bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    let _slot = state.media_jobs.try_acquire()?;
    let root = Workspace::new()?;
    let source = root.0.join("preview.png");
    let result = root.0.join("preview.avif");
    fs::write(&source, bytes).await?;
    encode_still(&source, &result).await?;
    Ok(fs::read(result).await?)
}

async fn make_social_preview(root: &Path, directory: &Path, id: Uuid) -> anyhow::Result<()> {
    let result = root.join("social.avif");
    let source = root.join("social-source.png");
    let mut command = magick();
    command
        .arg(frame(root, 0))
        .args([
            "-background",
            "#ffffff",
            "-alpha",
            "remove",
            "-alpha",
            "off",
            "-resize",
            "1200x630^",
            "-gravity",
            "center",
            "-extent",
            "1200x630",
            "-quality",
            "86",
            "-strip",
        ])
        .arg(&source);
    process(command).await?;
    encode_still(&source, &result).await?;
    let pending = directory.join(format!(".{id}-social-{}.pending", Uuid::new_v4()));
    let publish = async {
        fs::copy(result, &pending).await?;
        publish_variant(&pending, directory.join(format!("{id}-social.avif"))).await
    }
    .await;
    if publish.is_err() {
        let _ = fs::remove_file(pending).await;
    }
    publish?;
    Ok(())
}

pub async fn backfill_social_previews(state: AppState) {
    let rows = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id,extension FROM media_images
         WHERE NOT social_preview_ready
         ORDER BY created_at DESC LIMIT 120",
    )
    .fetch_all(&state.db)
    .await;
    let directory = state.config.media_dir.join("images");
    for (id, extension) in rows.unwrap_or_default() {
        let _slot = state.priority.admit().await;
        let result = async {
            let _slot = state.media_jobs.acquire().await?;
            let root = Workspace::new()?;
            let bytes = read_media_source(&state, &format!("{id}.{extension}")).await?;
            ensure!(bytes.len() <= MAX_INPUT, "Изображение слишком велико");
            let _ = normalize(&root.0, &bytes, Format::from_bytes(&bytes)?).await?;
            make_social_preview(&root.0, &directory, id).await?;
            sqlx::query("UPDATE media_images SET social_preview_ready=true WHERE id=$1")
                .bind(id)
                .execute(&state.db)
                .await?;
            crate::services::storage_hub::enqueue_media_files(&state, id, &[format!("{id}-social.avif")]).await;
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(%id, %error, "Не удалось подготовить 1200x630 соцпревью");
        }
    }
}

pub fn image_location(path: &str) -> Option<(Uuid, &'static str)> {
    let (id, extension) = path.strip_prefix("/media/images/")?.rsplit_once('.')?;
    let id = Uuid::parse_str(id).ok()?;
    let extension = match extension {
        "avif" => "avif",
        "gif" => "gif",
        "jpg" => "jpg",
        "png" => "png",
        "webp" => "webp",
        _ => return None,
    };
    (path == image_url(id, extension)).then_some((id, extension))
}

#[derive(Serialize)]
pub struct StoredImage {
    pub id: Uuid,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub bytes: usize,
    pub score: f64,
    pub original_kept: bool,
}

impl StoredImage {
    fn new(id: Uuid, extension: &str, size: (i32, i32, i32), bytes: i64, score: f64, original_kept: bool) -> Self {
        Self {
            id, url: image_url(id, extension), width: size.0 as u32, height: size.1 as u32,
            frames: size.2 as usize, bytes: bytes as usize, score, original_kept,
        }
    }
}

pub async fn import(
    state: &AppState,
    user: Option<Uuid>,
    bytes: &[u8],
    photo: bool,
) -> anyhow::Result<StoredImage> {
    let _slot = timeout(Duration::from_secs(120), state.media_jobs.acquire()).await??;
    convert(state, user, bytes, photo, Artwork::Standard).await
}

async fn consider(
    root: &Path,
    candidate: &Path,
    metadata: &Frames,
    threshold: f64,
    best: &mut (usize, Option<(PathBuf, f64)>),
) -> anyhow::Result<()> {
    let size = fs::metadata(candidate).await?.len() as usize;
    if size < best.0
        && let Some(score) = verified(root, candidate, metadata, threshold).await?
    {
        *best = (size, Some((candidate.to_owned(), score)));
    }
    Ok(())
}

pub async fn import_diagram(state: &AppState, user: Uuid, bytes: &[u8]) -> anyhow::Result<StoredImage> {
    let _slot = timeout(Duration::from_secs(120), state.media_jobs.acquire()).await??;
    convert(state, Some(user), bytes, false, Artwork::Diagram).await
}

async fn cached_image<'a>(
    db: impl sqlx::Executor<'a, Database = sqlx::Postgres>,
    user: Option<Uuid>,
    digest: &[u8],
    photo: bool,
) -> anyhow::Result<Option<StoredImage>> {
    let previous: Option<(Uuid, String, i32, i32, i32, i64, f64, bool)> = sqlx::query_as(
        "SELECT id,extension,width,height,frame_count,size_bytes,min_quality,original_kept
         FROM media_images WHERE uploaded_by IS NOT DISTINCT FROM $1 AND source_sha256=$2
           AND (original_kept OR source_photo=$3) ORDER BY original_kept DESC LIMIT 1"
    ).bind(user).bind(digest).bind(photo).fetch_optional(db).await?;
    if let Some((id, extension, width, height, frames, bytes, score, original)) = previous {
        return Ok(Some(StoredImage::new(id, &extension, (width, height, frames), bytes, score, original)));
    }
    Ok(None)
}

enum Artwork { Standard, Diagram, Cover }

pub async fn import_cover(state: &AppState, user: Uuid, bytes: &[u8]) -> anyhow::Result<StoredImage> {
    let _slot = timeout(Duration::from_secs(120), state.media_jobs.acquire()).await??;
    convert(state, Some(user), bytes, false, Artwork::Cover).await
}

async fn convert(
    state: &AppState,
    user: Option<Uuid>,
    bytes: &[u8],
    photo: bool,
    artwork: Artwork,
) -> anyhow::Result<StoredImage> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_INPUT,
        "Файл должен быть не больше 20 МиБ"
    );
    let format = Format::from_bytes(bytes)?;
    let diagram=matches!(artwork, Artwork::Diagram);
    let cover=matches!(artwork, Artwork::Cover);
    let digest = if cover {
        Sha256::new().chain_update(b"oss-cover-v1").chain_update(bytes).finalize()
    } else if diagram {
        ensure!(format == Format::Png, "Для схемы нужен кадр холста");
        Sha256::new().chain_update(b"blog-diagram-v1").chain_update(bytes).finalize()
    } else { Sha256::digest(bytes) };
    // Encoding can outlive the pool's idle transaction timeout.
    if let Some(image) = cached_image(&state.db, user, digest.as_slice(), photo).await? {
        return Ok(image);
    }
    let root = Workspace::new()?;
    let metadata = normalize(&root.0, bytes, format).await?;
    let threshold = if photo && metadata.delays.len() == 1 { 85.0 } else { 90.0 };
    let original_extension = format.web_extension();
    let mut best = (if original_extension.is_some() { bytes.len() } else { usize::MAX }, None);
    if cover || diagram {
        if cover {
            ensure!(metadata.delays.len()==1 && (640..=4096).contains(&metadata.width)
                && (360..=4096).contains(&metadata.height), "Выберите неподвижное изображение от 640 × 360 до 4096 × 4096");
        } else {
        ensure!(metadata.delays.len()==1 && metadata.width==1440
            && matches!(metadata.height,456|652|848|1044), "Проверьте размер схемы");
        }
        let target = root.0.join("diagram.avif");
        let mut cmd = program("avifenc");
        cmd.args(["--jobs","2","--speed","6","--qcolor","78","--qalpha","100","--yuv","444"])
            .arg(frame(&root.0,0)).arg(&target);
        process(cmd).await?;
        let mut score = verified(&root.0, &target, &metadata, threshold).await?;
        if score.is_none() {
            let mut cmd = program("avifenc");
            cmd.args(["--jobs","2","--speed","6","--lossless","--cicp","1/13/0"])
                .arg(frame(&root.0,0)).arg(&target);
            process(cmd).await?;
            score = verified(&root.0, &target, &metadata, threshold).await?;
        }
        best.1 = Some((target,score.context("Изображение не прошло проверку качества")?));
    } else if format != Format::Avif || metadata.delays.len() != 1 {
        let chromas: &[&str] = if threshold == 85.0 { &["420", "444"] } else { &["444"] };
        for &chroma in chromas {
            for quality in [55, 65, 75, 85, 95] {
                let path = root.0.join(format!("encoded-{chroma}-{quality}.avif"));
                let trial = async {
                    encode(&root.0, &metadata, quality, chroma, &path).await?;
                    consider(&root.0, &path, &metadata, threshold, &mut best).await
                }.await;
                if let Err(error) = trial {
                    tracing::debug!(%error, "AVIF candidate failed validation");
                }
            }
        }
        let lossless = root.0.join("lossless.avif");
        if encode(&root.0, &metadata, 100, "444", &lossless).await.is_ok()
            && let Err(error) = consider(&root.0, &lossless, &metadata, threshold, &mut best).await
        {
            tracing::debug!(%error, "Lossless AVIF candidate failed validation");
        }

        if metadata.delays.len() == 1 && state.config.media_ffmpeg_enabled {
            let first = frame(&root.0, 0);
            let opaque = tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
                Ok(image::open(first)?.into_rgba8().pixels().all(|pixel| pixel[3] == 255))
            }).await??;
            if opaque {
                for quality in [4, 8, 16, 22, 28] {
                    let path = root.0.join(format!("ffmpeg-{quality}.avif"));
                    let trial = async {
                        encode_ffmpeg(&root.0, quality, &path).await?;
                        consider(&root.0, &path, &metadata, threshold, &mut best).await
                    }.await;
                    if let Err(error) = trial {
                        tracing::debug!(%error, "FFmpeg AVIF candidate unavailable");
                        break;
                    }
                }
            }
        }
    }

    let (encoded, extension, score, original_kept) = match best.1 {
        Some((path, score)) => (fs::read(path).await?, "avif", score, false),
        None => (
            bytes.to_vec(),
            original_extension.context("AVIF не прошёл проверку качества")?,
            100.0,
            true,
        ),
    };
    let id = Uuid::new_v4();
    let dir = state.config.media_dir.join("images");
    fs::create_dir_all(&dir).await?;
    let path = dir.join(format!("{id}.{extension}"));
    let pending = dir.join(format!(".{id}.pending"));
    let dimensions = (metadata.width as i32, metadata.height as i32, metadata.delays.len() as i32);
    let duration = metadata.duration_ms();
    let size = encoded.len() as i64;
    enum ImportOutcome<'a> {
        Inserted(sqlx::Transaction<'a, sqlx::Postgres>, Vec<String>),
        Existing(StoredImage),
    }
    let result = async {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&pending).await?;
        file.write_all(&encoded).await?;
        file.sync_all().await?;
        drop(file);
        fs::rename(&pending, &path).await?;
        let poster_ready = if duration.is_some() {
            match make_poster(&root.0, &dir, id).await {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%id, %error, "Не удалось подготовить постер при загрузке");
                    false
                }
            }
        } else { false };
        let (small,large,preview_checked)=match make_catalog_variants(&root.0,&dir,id,metadata.width,size,metadata.delays.len()).await {
            Ok((small,large))=>(small,large,true),
            Err(error)=>{
                tracing::warn!(%id,%error,"Не удалось подготовить превью каталога при загрузке");
                (false,false,false)
            }
        };
        let filmstrip = match make_filmstrip(&root.0,&dir,id,metadata.width,size).await {
            Ok(widths) => Some(widths),
            Err(error) => {tracing::warn!(%id,%error,"Filmstrip generation deferred");None}
        };
        let social_preview_ready = match make_social_preview(&root.0, &dir, id).await {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%id, %error, "Social preview generation deferred");
                false
            }
        };
        let mut created_files = vec![format!("{id}.{extension}")];
        if poster_ready { created_files.push(format!("{id}-poster.avif")); }
        if small { created_files.push(format!("{id}-card-480.avif")); }
        if large { created_files.push(format!("{id}-card-832.avif")); }
        if social_preview_ready { created_files.push(format!("{id}-social.avif")); }
        if let Some(widths) = &filmstrip {
            for w in widths {
                if *w == 216 || *w == 324 {
                    created_files.push(format!("{id}-card-{w}.avif"));
                }
            }
        }
        // A concurrent importer may have finished while we encoded our private files.
        let mut transaction = state.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(i64::from_be_bytes(digest[..8].try_into()?))
            .execute(&mut *transaction).await?;
        if let Some(image) = cached_image(&mut *transaction, user, digest.as_slice(), photo).await? {
            transaction.rollback().await?;
            return Ok(ImportOutcome::Existing(image));
        }
        sqlx::query("INSERT INTO media_images(id,uploaded_by,width,height,frame_count,size_bytes,min_quality,
                     extension,source_sha256,source_photo,original_kept,poster_ready,duration_ms,
                     catalog_preview_480,catalog_preview_832,catalog_preview_checked,filmstrip_widths,social_preview_ready)
                     VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18)")
            .bind(id).bind(user).bind(dimensions.0).bind(dimensions.1).bind(dimensions.2)
            .bind(size).bind(score).bind(extension).bind(digest.as_slice()).bind(photo).bind(original_kept)
            .bind(poster_ready).bind(duration).bind(small).bind(large).bind(preview_checked).bind(filmstrip).bind(social_preview_ready)
            .execute(&mut *transaction).await?;
        Ok::<_, anyhow::Error>(ImportOutcome::Inserted(transaction, created_files))
    }.await;
    let (transaction, created_files) = match result {
        Ok(ImportOutcome::Inserted(tx, files)) => (tx, files),
        other => {
            let _ = fs::remove_file(&pending).await;
            let _ = fs::remove_file(&path).await;
            let _ = fs::remove_file(dir.join(format!("{id}-poster.avif"))).await;
            let _ = fs::remove_file(dir.join(format!("{id}-social.avif"))).await;
            for width in [216,324,480,832] { let _ = fs::remove_file(dir.join(format!("{id}-card-{width}.avif"))).await; }
            return match other {
                Ok(ImportOutcome::Existing(existing)) => Ok(existing),
                Err(error) => Err(error),
                _ => unreachable!(),
            };
        }
    };
    transaction.commit().await?;
    crate::services::storage_hub::enqueue_media_files(state, id, &created_files).await;
    Ok(StoredImage::new(id, extension, dimensions, size, score, original_kept))
}

/// Build a non-distorted 1280x720 branded catalog cover AVIF from an already-ingested media image.
/// Uses the existing safe `normalize()` decoder so AVIF, GIF, WebP, PNG and JPEG are all supported.
pub async fn create_branded_module_cover(
    state: &AppState,
    seller_id: Uuid,
    source_image_url: &str,
) -> anyhow::Result<StoredImage> {
    let (source_id, source_ext) =
        image_location(source_image_url).context("Неверный адрес исходного изображения")?;
    let png_bytes = {
        let _slot = timeout(Duration::from_secs(120), state.media_jobs.acquire()).await??;
        let bytes = read_media_source(state, &format!("{source_id}.{source_ext}")).await?;
        ensure!(bytes.len() <= MAX_INPUT, "Изображение слишком велико");
        let root = Workspace::new()?;
        let _ = normalize(&root.0, &bytes, Format::from_bytes(&bytes)?).await?;
        let first_frame = fs::read(frame(&root.0, 0)).await?;
        tokio::task::spawn_blocking(move || {
            crate::services::import_enrichment::render_branded_cover_png(&first_frame)
        })
        .await??
    };
    import(state, Some(seller_id), &png_bytes, false).await
}

/// Process files that operators atomically rename into the configured staging directory.
pub async fn run_imports(state: AppState, incoming: PathBuf) {
    use tokio::io::AsyncReadExt;
    let mut tick = tokio::time::interval(Duration::from_secs(8));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let Ok(mut entries) = fs::read_dir(&incoming).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let extension = entry
                .path()
                .extension()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name.starts_with('.')
                || !matches!(
                    extension.as_str(),
                    "jpg"
                        | "jpeg"
                        | "png"
                        | "apng"
                        | "gif"
                        | "webp"
                        | "avif"
                        | "bmp"
                        | "tif"
                        | "tiff"
                )
                || !entry.file_type().await.is_ok_and(|kind| kind.is_file())
            {
                continue;
            }
            let _admission = state.priority.admit().await;
            let Ok(_slot) = state.media_jobs.try_acquire() else {
                break;
            };
            let job = Uuid::new_v4();
            let claimed = incoming.join(format!(".{job}.input"));
            if fs::rename(entry.path(), &claimed).await.is_err() {
                continue;
            }
            let result = async {
                let mut bytes = Vec::new();
                fs::File::open(&claimed)
                    .await?
                    .take((MAX_INPUT + 1) as u64)
                    .read_to_end(&mut bytes)
                    .await?;
                convert(&state, None, &bytes, false, Artwork::Standard).await
            }
            .await;
            match result {
                Ok(image) => {
                    let report = serde_json::json!({"source":name,"image":image});
                    if fs::write(incoming.join(format!("{job}.json")), report.to_string())
                        .await
                        .is_ok()
                    {
                        let _ = fs::remove_file(&claimed).await;
                    }
                }
                Err(error) => {
                    let failure = incoming.join("rejected");
                    if fs::create_dir_all(&failure).await.is_ok() {
                        let path = failure.join(format!("{job}.{extension}"));
                        let _ = fs::rename(&claimed, path).await;
                        let _ = fs::write(
                            failure.join(format!("{job}.json")),
                            serde_json::json!({"source":name,"error":error.to_string()})
                                .to_string(),
                        )
                        .await;
                    }
                }
            }
        }
    }
}

/// Bounded, private workspace. A photo is published only after all sizes pass decoding.
pub async fn avatar_variants(input: Vec<u8>) -> anyhow::Result<[Vec<u8>;4]> {
    let dir=Workspace::new()?;
    let pixels=if matches!(Format::from_bytes(&input)?,Format::Avif) {
        let source=dir.0.join("upload.avif");
        fs::write(&source,input).await?;
        let info=inspect(&source).await?;
        ensure!(info.delays.len()==1 && info.width.min(info.height)>=32,"invalid avatar");
        let png=dir.0.join("input.png");
        decode(&source,0,&png).await?;
        fs::read(png).await?
    } else {input};
    let square=tokio::task::spawn_blocking(move||avatar_square(&pixels)).await?.context("invalid photo")?;
    let mut output=std::array::from_fn(|_|Vec::new());
    for (index,size) in [32,64,96,192].into_iter().enumerate(){
        let src=dir.0.join("avatar.png");
        let target=dir.0.join(format!("{size}.avif"));
        let small=square.resize_exact(size,size,image::imageops::FilterType::Lanczos3);
        small.to_rgba8().save(&src)?;
        let mut cmd=program("avifenc");
        cmd.args(["--jobs","1","--speed","6","--qcolor","70","--qalpha","100","--yuv","444"])
           .arg(&src).arg(&target);
        process(cmd).await?;
        decode(&target,0,&dir.0.join("proof.png")).await?;
        ensure!(image::image_dimensions(dir.0.join("proof.png"))?==(size,size),"invalid size");
        output[index]=fs::read(target).await?;
    }
    Ok(output)
}
fn avatar_square(bytes: &[u8]) -> Option<image::DynamicImage> {
    use image::{GenericImageView, ImageFormat, ImageReader};
    use std::io::Cursor;
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(6000);
    limits.max_image_height = Some(6000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    use image::ImageDecoder;
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w.min(h) < 32
        || u64::from(w) * u64::from(h) > 12_000_000
        || decoder.total_bytes() > 64 * 1024 * 1024
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut decoded = image::DynamicImage::from_decoder(decoder).ok()?;
    decoded.apply_orientation(orientation);
    let (w, h) = decoded.dimensions();
    let side = w.min(h);
    Some(decoded.crop_imm((w-side)/2,(h-side)/2,side,side).resize_exact(192,192,image::imageops::FilterType::Lanczos3))
}
#[test]
fn rejects_active_and_broken_formats() {
    assert!(avatar_square(b"<svg onload='x()'/>").is_none());
    assert!(avatar_square(b"GIF89a").is_none());
    assert!(avatar_square(b"\x89PNG\r\n\x1a\n").is_none());
}

pub async fn check_art(bytes: &[u8]) -> anyhow::Result<()> {
    ensure!(bytes.len() <= 2_097_152 && Format::from_bytes(bytes)? == Format::Avif, "Expected AVIF");
    let work = Workspace::new()?;
    let path = work.0.join("art.avif");
    fs::write(&path,bytes).await?;
    let info=inspect(&path).await?;
    ensure!((info.width,info.height)==(1280,720) && info.delays.len()==1,"Expected a single 1280x720 frame");
    decode(&path,0,&work.0.join("frame.png")).await
}

// Private attachments must never enter the public media store.
pub async fn private_screenshot(input: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    static LIMIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _slot = LIMIT.try_acquire()?;
    let dir = Workspace::new()?;
    let src = dir.0.join("screen.png");
    let target = dir.0.join("screen.avif");
    if input.get(4..12)==Some(b"ftypavif") {
        fs::write(&target, &input).await?;
        let info=inspect_avif(&target,true).await?;
        ensure!(info.delays.len()==1 && info.width.max(info.height)<=4096 &&
            u64::from(info.width)*u64::from(info.height)<=8400000,"invalid screenshot");
        return Ok(input);
    }
    let path = src.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        use image::{ImageFormat, ImageReader};
        let format = image::guess_format(&input)?;
        ensure!(
            matches!(
                format,
                ImageFormat::Png | ImageFormat::WebP | ImageFormat::Jpeg
            ),
            "invalid type"
        );
        let mut reader = ImageReader::with_format(std::io::Cursor::new(&input), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 << 20);
        reader.limits(limits.clone());
        let (w, h) = reader.into_dimensions()?;
        ensure!(u64::from(w) * u64::from(h) <= 8400000, "invalid size");
        let mut reader = ImageReader::with_format(std::io::Cursor::new(input), format);
        reader.limits(limits.clone());
        reader.decode()?.to_rgba8().save(path)?;
        Ok(())
    })
    .await??;
    let mut cmd = program("avifenc");
    cmd.args([
        "--jobs", "1", "--speed", "8", "--qcolor", "78", "--yuv", "444",
    ])
    .arg(src)
    .arg(&target);
    process(cmd).await?;
    Ok(fs::read(target).await?)
}

pub(crate) mod letter;
