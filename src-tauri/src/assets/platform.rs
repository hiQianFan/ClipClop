use std::{fs::File, io::Read, path::Path};

use clipboard_rs::common::RustImage;

use crate::storage::FlavorData;

const PREVIEW_MAX_WIDTH: u32 = 960;
const PREVIEW_MAX_HEIGHT: u32 = 640;
const PREVIEW_MAX_PIXEL_SIZE: u32 = 960;
const THUMBNAIL_MAX_PIXEL_SIZE: u32 = 96;
const ICON_MAX_PIXEL_SIZE: u32 = 64;
const MAX_FALLBACK_IMAGE_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub(super) fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 33
        || &bytes[..8] != b"\x89PNG\r\n\x1a\n"
        || bytes[8..12] != 13u32.to_be_bytes()
        || &bytes[12..16] != b"IHDR"
    {
        return None;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
    (width > 0 && height > 0).then_some((width, height))
}

pub(super) fn is_probable_image_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 4 {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 16];
    let Ok(read) = file.read(&mut header) else {
        return false;
    };
    is_probable_image_header(&header[..read])
}

fn is_probable_image_header(header: &[u8]) -> bool {
    if header.len() >= 8 && &header[..8] == b"\x89PNG\r\n\x1a\n" {
        return true;
    }
    if header.len() >= 3 && header[..3] == [0xFF, 0xD8, 0xFF] {
        return true;
    }
    if header.len() >= 6 && (&header[..6] == b"GIF87a" || &header[..6] == b"GIF89a") {
        return true;
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return true;
    }
    if header.len() >= 2 && &header[..2] == b"BM" {
        return true;
    }
    if header.len() >= 4 && (&header[..4] == b"II*\0" || &header[..4] == b"MM\0*") {
        return true;
    }
    if header.len() >= 4 && header[..4] == [0x00, 0x00, 0x01, 0x00] {
        return true;
    }
    if cfg!(target_os = "macos")
        && header.len() >= 12
        && &header[4..8] == b"ftyp"
        && matches!(
            &header[8..12],
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"avif" | b"avis"
        )
    {
        return true;
    }
    false
}

pub(super) fn preview_from_location(location: &FlavorData) -> Option<(&'static str, Vec<u8>)> {
    match location {
        FlavorData::Inline(bytes) => preview_from_png_bytes(bytes),
        FlavorData::File(path) => {
            if let Ok(header) = read_header(path) {
                if header.len() >= 8 && &header[..8] == b"\x89PNG\r\n\x1a\n" {
                    if let Ok(meta) = std::fs::metadata(path) {
                        if meta.len() <= 2 * 1024 * 1024 {
                            if let Ok(bytes) = std::fs::read(path) {
                                return preview_from_png_bytes(&bytes);
                            }
                        }
                    }
                }
            }
            preview_from_path(path)
        }
    }
}

pub(super) fn preview_from_png_bytes(bytes: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    if let Some((width, height)) = png_dimensions(bytes) {
        if width <= PREVIEW_MAX_WIDTH && height <= PREVIEW_MAX_HEIGHT {
            return Some(("image/png", bytes.to_vec()));
        }
    }
    thumbnail_from_bytes(
        bytes,
        PREVIEW_MAX_WIDTH,
        PREVIEW_MAX_HEIGHT,
        PREVIEW_MAX_PIXEL_SIZE,
    )
    .map(|png| ("image/png", png))
}

pub(super) fn preview_from_path(path: &Path) -> Option<(&'static str, Vec<u8>)> {
    if !is_probable_image_file(path) {
        return None;
    }
    thumbnail_from_path(
        path,
        PREVIEW_MAX_WIDTH,
        PREVIEW_MAX_HEIGHT,
        PREVIEW_MAX_PIXEL_SIZE,
    )
    .map(|png| ("image/png", png))
}

pub(super) fn thumbnail_from_location(location: &FlavorData) -> Option<(&'static str, Vec<u8>)> {
    let png = match location {
        FlavorData::Inline(bytes) => thumbnail_from_bytes(
            bytes,
            THUMBNAIL_MAX_PIXEL_SIZE,
            THUMBNAIL_MAX_PIXEL_SIZE,
            THUMBNAIL_MAX_PIXEL_SIZE,
        ),
        FlavorData::File(path) => thumbnail_from_path(
            path,
            THUMBNAIL_MAX_PIXEL_SIZE,
            THUMBNAIL_MAX_PIXEL_SIZE,
            THUMBNAIL_MAX_PIXEL_SIZE,
        ),
    }?;
    Some(("image/png", png))
}

pub(super) fn thumbnail_from_png_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    thumbnail_from_bytes(
        bytes,
        THUMBNAIL_MAX_PIXEL_SIZE,
        THUMBNAIL_MAX_PIXEL_SIZE,
        THUMBNAIL_MAX_PIXEL_SIZE,
    )
}

fn read_header(path: &Path) -> std::io::Result<[u8; 16]> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 16];
    let _ = file.read(&mut header)?;
    Ok(header)
}

#[cfg(target_os = "macos")]
fn thumbnail_from_bytes(
    bytes: &[u8],
    fallback_width: u32,
    fallback_height: u32,
    max_pixel_size: u32,
) -> Option<Vec<u8>> {
    macos_imageio::thumbnail_from_bytes(bytes, max_pixel_size).or_else(|| {
        clipboard_rs::RustImageData::from_bytes(bytes)
            .and_then(|image| image.thumbnail(fallback_width, fallback_height))
            .and_then(|image| image.to_png())
            .ok()
            .map(|buffer| buffer.get_bytes().to_vec())
    })
}

#[cfg(not(target_os = "macos"))]
fn thumbnail_from_bytes(
    bytes: &[u8],
    fallback_width: u32,
    fallback_height: u32,
    _max_pixel_size: u32,
) -> Option<Vec<u8>> {
    clipboard_rs::RustImageData::from_bytes(bytes)
        .and_then(|image| image.thumbnail(fallback_width, fallback_height))
        .and_then(|image| image.to_png())
        .ok()
        .map(|buffer| buffer.get_bytes().to_vec())
}

#[cfg(target_os = "macos")]
fn thumbnail_from_path(
    path: &Path,
    fallback_width: u32,
    fallback_height: u32,
    max_pixel_size: u32,
) -> Option<Vec<u8>> {
    macos_imageio::thumbnail_from_path(path, max_pixel_size).or_else(|| {
        let len = std::fs::metadata(path).ok()?.len();
        if len > MAX_FALLBACK_IMAGE_FILE_BYTES {
            return None;
        }
        clipboard_rs::RustImageData::from_path(&path.to_string_lossy())
            .and_then(|image| image.thumbnail(fallback_width, fallback_height))
            .and_then(|image| image.to_png())
            .ok()
            .map(|buffer| buffer.get_bytes().to_vec())
    })
}

#[cfg(not(target_os = "macos"))]
fn thumbnail_from_path(
    path: &Path,
    fallback_width: u32,
    fallback_height: u32,
    _max_pixel_size: u32,
) -> Option<Vec<u8>> {
    let len = std::fs::metadata(path).ok()?.len();
    if len > MAX_FALLBACK_IMAGE_FILE_BYTES {
        return None;
    }
    clipboard_rs::RustImageData::from_path(&path.to_string_lossy())
        .and_then(|image| image.thumbnail(fallback_width, fallback_height))
        .and_then(|image| image.to_png())
        .ok()
        .map(|buffer| buffer.get_bytes().to_vec())
}

#[cfg(target_os = "macos")]
pub(super) fn source_app_icon(app_id: &str) -> Option<(&'static str, Vec<u8>)> {
    use std::process::Command;

    let executable = Path::new(app_id);
    let app_bundle = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))?;
    let resources = app_bundle.join("Contents/Resources");
    let declared_name = Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIconFile"])
        .arg(app_bundle.join("Contents/Info.plist"))
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|name| name.trim().to_owned());
    let declared_icon = declared_name.map(|name| {
        resources.join(if name.ends_with(".icns") {
            name
        } else {
            format!("{name}.icns")
        })
    });
    let icon = declared_icon.filter(|path| path.exists()).or_else(|| {
        std::fs::read_dir(&resources)
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "icns")
            })
    })?;
    if let Some(bytes) = macos_imageio::thumbnail_from_path(&icon, ICON_MAX_PIXEL_SIZE) {
        return Some(("image/png", bytes));
    }
    convert_icon(
        Command::new("/usr/bin/sips")
            .args(["-s", "format", "png", "-Z", "64"])
            .arg(&icon)
            .arg("--out"),
    )
    .map(|bytes| ("image/png", bytes))
}

#[cfg(target_os = "macos")]
fn convert_icon(command: &mut std::process::Command) -> Option<Vec<u8>> {
    let output_path =
        std::env::temp_dir().join(format!("clipclop-icon-{}.png", uuid::Uuid::now_v7()));
    let output = command.arg(&output_path).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let bytes = std::fs::read(&output_path).ok();
    let _ = std::fs::remove_file(output_path);
    bytes.and_then(icon_png_bytes)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(super) fn icon_png_bytes(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if let Some((width, height)) = png_dimensions(&bytes) {
        if width <= ICON_MAX_PIXEL_SIZE && height <= ICON_MAX_PIXEL_SIZE {
            return Some(bytes);
        }
    }
    thumbnail_from_bytes(
        &bytes,
        ICON_MAX_PIXEL_SIZE,
        ICON_MAX_PIXEL_SIZE,
        ICON_MAX_PIXEL_SIZE,
    )
}

#[cfg(target_os = "windows")]
pub(super) fn source_app_icon(app_id: &str) -> Option<(&'static str, Vec<u8>)> {
    use std::os::windows::process::CommandExt;

    let output_path =
        std::env::temp_dir().join(format!("clipclop-icon-{}.png", uuid::Uuid::now_v7()));
    let escaped_app = app_id.replace('\'', "''");
    let escaped_output = output_path.to_string_lossy().replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Drawing; $i=[System.Drawing.Icon]::ExtractAssociatedIcon('{escaped_app}'); if ($i) {{ $i.ToBitmap().Save('{escaped_output}', [System.Drawing.Imaging.ImageFormat]::Png); $i.Dispose() }}"
    );
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let bytes = std::fs::read(&output_path).ok();
    let _ = std::fs::remove_file(output_path);
    bytes.and_then(icon_png_bytes).map(|png| ("image/png", png))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) fn source_app_icon(_app_id: &str) -> Option<(&'static str, Vec<u8>)> {
    None
}

#[cfg(target_os = "macos")]
mod macos_imageio {
    use std::{ffi::c_void, path::Path, ptr::null};

    use core_foundation::{
        base::{CFType, TCFType},
        boolean::CFBoolean,
        data::CFData,
        dictionary::CFDictionary,
        number::CFNumber,
        string::{CFString, CFStringRef},
        url::CFURL,
    };

    type CGImageSourceRef = *const c_void;
    type CGImageDestinationRef = *const c_void;
    type CGImageRef = *const c_void;
    type CFMutableDataRef = *mut c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFDataCreateMutable(allocator: *const c_void, capacity: isize) -> CFMutableDataRef;
        fn CFDataGetLength(the_data: *const c_void) -> isize;
        fn CFDataGetBytePtr(the_data: *const c_void) -> *const u8;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
        static kCGImageSourceShouldCache: CFStringRef;
        static kCGImageSourceShouldCacheImmediately: CFStringRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;

        fn CGImageSourceCreateWithURL(
            url: core_foundation::url::CFURLRef,
            options: core_foundation::dictionary::CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceCreateWithData(
            data: core_foundation::data::CFDataRef,
            options: core_foundation::dictionary::CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceCreateThumbnailAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: core_foundation::dictionary::CFDictionaryRef,
        ) -> CGImageRef;

        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            ut_type: CFStringRef,
            count: usize,
            options: core_foundation::dictionary::CFDictionaryRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            idst: CGImageDestinationRef,
            image: CGImageRef,
            properties: core_foundation::dictionary::CFDictionaryRef,
        );
        fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> bool;
    }

    struct CfPtr(*const c_void);

    impl Drop for CfPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    pub(super) fn thumbnail_from_path(path: &Path, max_pixel_size: u32) -> Option<Vec<u8>> {
        tauri_nspanel::objc2::rc::autoreleasepool(|_| {
            let url = CFURL::from_path(path, false)?;
            let source =
                CfPtr(unsafe { CGImageSourceCreateWithURL(url.as_concrete_TypeRef(), null()) });
            encode_thumbnail(source.0, max_pixel_size)
        })
    }

    pub(super) fn thumbnail_from_bytes(bytes: &[u8], max_pixel_size: u32) -> Option<Vec<u8>> {
        tauri_nspanel::objc2::rc::autoreleasepool(|_| {
            let data = CFData::from_buffer(bytes);
            let source =
                CfPtr(unsafe { CGImageSourceCreateWithData(data.as_concrete_TypeRef(), null()) });
            encode_thumbnail(source.0, max_pixel_size)
        })
    }

    fn encode_thumbnail(source: CGImageSourceRef, max_pixel_size: u32) -> Option<Vec<u8>> {
        if source.is_null() {
            return None;
        }
        let max_px = CFNumber::from(i32::try_from(max_pixel_size).ok()?);
        let options = unsafe {
            let keys = [
                CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailFromImageAlways),
                CFString::wrap_under_get_rule(kCGImageSourceCreateThumbnailWithTransform),
                CFString::wrap_under_get_rule(kCGImageSourceShouldCache),
                CFString::wrap_under_get_rule(kCGImageSourceShouldCacheImmediately),
                CFString::wrap_under_get_rule(kCGImageSourceThumbnailMaxPixelSize),
            ];
            let pairs: [(CFString, CFType); 5] = [
                (keys[0].clone(), CFBoolean::true_value().as_CFType()),
                (keys[1].clone(), CFBoolean::true_value().as_CFType()),
                (keys[2].clone(), CFBoolean::false_value().as_CFType()),
                (keys[3].clone(), CFBoolean::false_value().as_CFType()),
                (keys[4].clone(), max_px.as_CFType()),
            ];
            CFDictionary::from_CFType_pairs(&pairs)
        };
        let thumbnail = CfPtr(unsafe {
            CGImageSourceCreateThumbnailAtIndex(source, 0, options.as_concrete_TypeRef())
        });
        if thumbnail.0.is_null() {
            return None;
        }
        let output = CfPtr(unsafe { CFDataCreateMutable(null(), 0) });
        if output.0.is_null() {
            return None;
        }
        let png_type = CFString::new("public.png");
        let destination = CfPtr(unsafe {
            CGImageDestinationCreateWithData(
                output.0 as CFMutableDataRef,
                png_type.as_concrete_TypeRef(),
                1,
                null(),
            )
        });
        if destination.0.is_null() {
            return None;
        }
        unsafe {
            CGImageDestinationAddImage(destination.0, thumbnail.0, null());
            if !CGImageDestinationFinalize(destination.0) {
                return None;
            }
            let len = CFDataGetLength(output.0);
            if len <= 0 {
                return None;
            }
            let ptr = CFDataGetBytePtr(output.0);
            if ptr.is_null() {
                return None;
            }
            Some(std::slice::from_raw_parts(ptr, len as usize).to_vec())
        }
    }
}
