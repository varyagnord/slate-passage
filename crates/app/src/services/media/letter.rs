//! Mail is untrusted. Reuse the restricted decoder, never pass sender filenames
//! to a command, and re-encode even an AVIF to remove EXIF and other metadata.
use super::*;

async fn canvas(bytes: &[u8], inline: bool) -> anyhow::Result<Option<Vec<u8>>> {
    ensure!(bytes.len() <= 8 << 20, "mail size");
    let format = Format::from_bytes(bytes)?;
    ensure!(
        matches!(format, Format::Jpeg | Format::Png | Format::Avif),
        "mail format"
    );
    let root = Workspace::new()?;
    let info = normalize(&root.0, bytes, format).await?;
    ensure!(info.delays.len() == 1, "still only");
    if info.width < 640 || info.height < 360 {
        if inline {
            return Ok(None);
        }
        anyhow::bail!("small");
    }
    let source = frame(&root.0, 0);
    let target = root.0.join("cover.png");
    let mut op = magick();
    // Fit the whole illustration, including edge lettering, without stretching.
    // Extend only the background when the aspect ratio differs.
    op.env("MAGICK_TEMPORARY_PATH", &root.0)
        .arg(&source)
        .args([
            "-background",
            "white",
            "-alpha",
            "remove",
            "-alpha",
            "off",
            "(",
            "+clone",
            "-resize",
            "1280x720^",
            "-gravity",
            "center",
            "-extent",
            "1280x720",
            "-resize",
            "160x90!",
            "-blur",
            "0x5",
            "-resize",
            "1280x720!",
            ")",
            "+swap",
            "-resize",
            "1280x720",
            "-gravity",
            "center",
            "-compose",
            "over",
            "-composite",
            "-strip",
        ])
        .arg(&target);
    process(op).await?;
    Ok(Some(fs::read(target).await?))
}

pub(crate) async fn ingest(
    state: &AppState,
    owner: Uuid,
    bytes: &[u8],
    inline: bool,
) -> anyhow::Result<Option<String>> {
    let _slot = timeout(Duration::from_secs(120), state.media_jobs.acquire()).await??;
    let Some(png) = canvas(bytes, inline).await? else {
        return Ok(None);
    };
    let saved = convert(state, Some(owner), &png, false, Artwork::Cover).await?;
    ensure!(
        (saved.width, saved.height, saved.frames) == (1280, 720, 1) && saved.url.ends_with(".avif"),
        "output"
    );
    Ok(Some(saved.url))
}

// MAX rejects AVIF uploads. Only the authenticated bot gets the transient PNG.
/// Transient multipart representation for messengers. Only AVIF is stored on the site.
pub(crate) async fn transport_png(state: &AppState, bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    ensure!((1..=MAX_INPUT).contains(&bytes.len()), "cover size");
    let _slot = timeout(Duration::from_secs(8), state.media_jobs.acquire()).await??;
    let root = Workspace::new()?;
    let input = root.0.join("original.avif");
    fs::write(&input, bytes).await?;
    let meta = inspect(&input).await?;
    ensure!(
        meta.delays.len() == 1 && u64::from(meta.width) * u64::from(meta.height) <= 16_000_000,
        "cover dimensions"
    );
    let png = root.0.join("cover.png");
    decode(&input, 0, &png).await?;
    ensure!(
        fs::metadata(&png).await?.len() <= 10_000_000,
        "upload limit"
    );
    Ok(fs::read(png).await?)
}

pub(crate) async fn max_preview(state: &AppState, path: &str) -> anyhow::Result<Vec<u8>> {
    let (id, "avif") = image_location(path).context("cover path")? else {
        anyhow::bail!("cover format")
    };
    let _slot = timeout(Duration::from_secs(8), state.media_jobs.acquire()).await??;
    let bytes = read_media_source(state, &format!("{id}.avif")).await?;
    ensure!(bytes.len() <= MAX_INPUT, "preview size");
    let root = Workspace::new()?;
    let input = root.0.join("selected.avif");
    fs::write(&input, bytes).await?;
    let meta = inspect(&input).await?;
    ensure!(
        (meta.width, meta.height, meta.delays.len()) == (1280, 720, 1),
        "preview size"
    );
    let png = root.0.join("preview.png");
    decode(&input, 0, &png).await?;
    Ok(fs::read(png).await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn whole_image_including_edges_and_no_signature() {
        for (w, h) in [(640, 640), (1280, 720), (1600, 400), (800, 1200), (80, 40)] {
            let mut input = image::RgbImage::from_pixel(w, h, image::Rgb([30, 60, 130]));
            for (x, y, p) in input.enumerate_pixels_mut() {
                if x < w / 10 || y < h / 10 || x >= w - w / 10 || y >= h - h / 10 {
                    *p = image::Rgb([240, 15, 20]);
                }
            }
            let mut buf = std::io::Cursor::new(Vec::new());
            input.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            let result = canvas(buf.get_ref(), true).await.unwrap();
            if w < 640 {
                assert!(result.is_none());
                assert!(canvas(buf.get_ref(), false).await.is_err());
                continue;
            }
            let output = image::load_from_memory(&result.unwrap())
                .unwrap()
                .into_rgb8();
            assert_eq!(output.dimensions(), (1280, 720));
            let scale = (1280.0 / w as f64).min(720.0 / h as f64);
            for (x, y) in [(0.04, 0.5), (0.96, 0.5), (0.5, 0.04), (0.5, 0.96)] {
                assert!(
                    output.get_pixel(
                        (640. + (x - 0.5) * w as f64 * scale) as u32,
                        (360. + (y - 0.5) * h as f64 * scale) as u32
                    )[0] > 200
                );
            }
            assert!(output.get_pixel(640, 360)[0] < 60);
        }
        assert!(canvas(b"<svg/>", false).await.is_err());
    }
}
