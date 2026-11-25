//! The desktop supplies a codec, while the reusable core owns cover lookup and storage.
use std::ptr::null;
use windows::Win32::{
    Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
        GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
    },
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize,
        StructuredStorage::{PropVariantClear, PropVariantToUInt16WithDefault, PROPVARIANT},
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET,
    },
    UI::Shell::SHCreateMemStream,
};

fn is_static_png(bytes: &[u8]) -> bool {
    let Some(mut chunks) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
        return false;
    };
    while let Some(header) = chunks.get(..8) {
        match &header[4..] {
            b"acTL" => return false,
            b"IDAT" => return true,
            _ => {}
        }
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let Some(next) = size.checked_add(12).and_then(|end| chunks.get(end..)) else {
            return false;
        };
        chunks = next;
    }
    false
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(crate) fn history_thumbnail(bytes: &[u8], edge: u32) -> Option<Vec<u8>> {
    let jpeg = bytes.starts_with(b"\xff\xd8\xff");
    if !jpeg && !is_static_png(bytes) {
        return None;
    }
    // Called on a blocking worker. All COM interfaces are dropped before uninitializing it.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.ok()?;
    let _com = Com;
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let input = SHCreateMemStream(Some(bytes))?;
        let decoder = factory
            .CreateDecoderFromStream(&input, null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        if decoder.GetFrameCount().ok()? != 1 {
            return None;
        }
        let source = decoder.GetFrame(0).ok()?;
        if let Ok(metadata) = source.GetMetadataQueryReader() {
            let mut orientation = PROPVARIANT::default();
            if metadata
                .GetMetadataByName(
                    windows::core::w!("/app1/ifd/{ushort=274}"),
                    &mut orientation,
                )
                .is_ok()
            {
                let value = PropVariantToUInt16WithDefault(&orientation, 1);
                let _ = PropVariantClear(&mut orientation);
                if value != 1 {
                    return None;
                }
            }
        }
        let (mut width, mut height) = (0, 0);
        source.GetSize(&mut width, &mut height).ok()?;
        let longest = width.max(height);
        if width == 0
            || height == 0
            || longest <= edge
            || u64::from(width) * u64::from(height) > 32_000_000
        {
            return None;
        }
        // Run on the full aspect ratio so the history view can keep its existing crop.
        let width = (u64::from(width) * u64::from(edge) / u64::from(longest)).max(1) as u32;
        let height = (u64::from(height) * u64::from(edge) / u64::from(longest)).max(1) as u32;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&source, width, height, WICBitmapInterpolationModeFant)
            .ok()?;
        let (format, mut pixels) = if jpeg {
            (GUID_ContainerFormatJpeg, GUID_WICPixelFormat24bppBGR)
        } else {
            (GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA)
        };
        let output = SHCreateMemStream(None)?;
        let encoder = factory.CreateEncoder(&format, null()).ok()?;
        encoder.Initialize(&output, WICBitmapEncoderNoCache).ok()?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options).ok()?;
        let frame = frame?;
        frame.Initialize(options.as_ref()).ok()?;
        frame.SetSize(width, height).ok()?;
        frame.SetPixelFormat(&mut pixels).ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &scaler,
                &pixels,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        frame.WriteSource(&converter, null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut status = STATSTG::default();
        output.Stat(&mut status, STATFLAG_NONAME).ok()?;
        let length = u32::try_from(status.cbSize).ok()?;
        if length == 0 || length as usize >= bytes.len() {
            return None;
        }
        output.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut result = vec![0; length as usize];
        let mut read = 0;
        output
            .Read(result.as_mut_ptr().cast(), length, Some(&mut read))
            .ok()
            .ok()?;
        (read == length).then_some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::history_thumbnail;

    #[test]
    fn history_thumbnail_preserves_png_and_bounds_the_larger_edge() {
        let original = include_bytes!("../../../../assets/question.png");
        let thumbnail = history_thumbnail(original, 160).expect("resize the built-in cover");
        assert!(thumbnail.starts_with(b"\x89PNG\r\n\x1a\n"));
        let width = u32::from_be_bytes(thumbnail[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(thumbnail[20..24].try_into().unwrap());
        assert_eq!(width.max(height), 160);
        assert!(thumbnail.len() < original.len());
        assert!(history_thumbnail(&thumbnail, 160).is_none());
        assert!(history_thumbnail(b"corrupt", 160).is_none());
        assert!(history_thumbnail(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x08acTL", 160).is_none());
    }
}
