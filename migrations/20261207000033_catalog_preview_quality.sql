UPDATE media_images SET catalog_preview_checked=false
WHERE catalog_preview_checked AND NOT catalog_preview_480 AND NOT catalog_preview_832
  AND frame_count=1 AND width>480 AND size_bytes>=65536;
