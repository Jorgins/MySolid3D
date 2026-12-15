//! COM Shell Thumbnail Provider (`IThumbnailProvider` + `IInitializeWithStream`) для `.ms3d` в Проводнике Windows.
#![cfg(target_os = "windows")]
#![allow(non_snake_case, non_camel_case_types)]

use image::imageops::FilterType;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

type HRESULT = i32;
type HBITMAP = *mut c_void;
type HDC = *mut c_void;

const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_FAIL: HRESULT = 0x8000_4005u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const WTSAT_ARGB: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

/// {A7C4E910-5B3D-4F82-9C1A-3E6D28F40195}
const CLSID_MYSOLID3D_THUMB: GUID = GUID {
    data1: 0xA7C4_E910,
    data2: 0x5B3D,
    data3: 0x4F82,
    data4: [0x9C, 0x1A, 0x3E, 0x6D, 0x28, 0xF4, 0x01, 0x95],
};

/// {00000000-0000-0000-C000-000000000046}
const IID_IUNKNOWN: GUID = GUID {
    data1: 0x0000_0000,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// {00000001-0000-0000-C000-000000000046}
const IID_ICLASS_FACTORY: GUID = GUID {
    data1: 0x0000_0001,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// {E357FCCD-A995-4576-B01F-234630154E96}
const IID_ITHUMBNAIL_PROVIDER: GUID = GUID {
    data1: 0xE357_FCCD,
    data2: 0xA995,
    data3: 0x4576,
    data4: [0xB0, 0x1F, 0x23, 0x46, 0x30, 0x15, 0x4E, 0x96],
};

/// {B824B49D-22AC-4161-AC8A-9916E8FA3F7F}
const IID_IINITIALIZE_WITH_STREAM: GUID = GUID {
    data1: 0xB824_B49D,
    data2: 0x22AC,
    data3: 0x4161,
    data4: [0xAC, 0x8A, 0x99, 0x16, 0xE8, 0xFA, 0x3F, 0x7F],
};

#[repr(C)]
struct BITMAPINFOHEADER {
    biSize: u32,
    biWidth: i32,
    biHeight: i32,
    biPlanes: u16,
    biBitCount: u16,
    biCompression: u32,
    biSizeImage: u32,
    biXPelsPerMeter: i32,
    biYPelsPerMeter: i32,
    biClrUsed: u32,
    biClrImportant: u32,
}

#[repr(C)]
struct BITMAPINFO {
    bmiHeader: BITMAPINFOHEADER,
    bmiColors: [u32; 1],
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateDIBSection(
        hdc: HDC,
        pbmi: *const BITMAPINFO,
        usage: u32,
        ppvBits: *mut *mut u8,
        hSection: *mut c_void,
        offset: u32,
    ) -> HBITMAP;
}

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---- Внешний COM IStream (минимальный vtable до Seek) ----

#[repr(C)]
struct IStreamVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    Read: unsafe extern "system" fn(*mut c_void, *mut u8, u32, *mut u32) -> HRESULT,
    Write: unsafe extern "system" fn(*mut c_void, *const u8, u32, *mut u32) -> HRESULT,
    Seek: unsafe extern "system" fn(*mut c_void, i64, u32, *mut u64) -> HRESULT,
}

#[repr(C)]
struct IStream {
    vtbl: *const IStreamVtbl,
}

unsafe fn read_all_stream(pstream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if pstream.is_null() {
        return Err(E_INVALIDARG);
    }
    let stream = &*(pstream as *const IStream);
    let vtbl = &*stream.vtbl;
    let mut new_pos = 0u64;
    let _ = (vtbl.Seek)(pstream, 0, 0 /* STREAM_SEEK_SET */, &mut new_pos);

    const MAX_BYTES: usize = 64 * 1024 * 1024;
    let mut out = Vec::new();
    let mut buf = [0u8; 65536];
    loop {
        let mut read = 0u32;
        let hr = (vtbl.Read)(pstream, buf.as_mut_ptr(), buf.len() as u32, &mut read);
        if hr < 0 {
            return Err(hr);
        }
        if read == 0 {
            break;
        }
        if out.len() + read as usize > MAX_BYTES {
            return Err(E_FAIL);
        }
        out.extend_from_slice(&buf[..read as usize]);
        if hr == S_FALSE {
            break;
        }
    }
    Ok(out)
}

// ---- Извлечение встроенного PNG (Base64) из .ms3d ----

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a' + 26) as u32),
            b'0'..=b'9' => Some((b - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &b in input {
        if b == b'=' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = val(b)?;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn extract_thumbnail_png(ms3d_bytes: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(ms3d_bytes).ok()?;
    let key_pos = text.rfind("\"thumbnail_png\"")?;
    let after_key = &text[key_pos + "\"thumbnail_png\"".len()..];
    let colon = after_key.find(':')?;
    let rest = after_key[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end_quote = rest.find('"')?;
    decode_base64(rest[..end_quote].as_bytes())
}

fn png_to_hbitmap(png: &[u8], cx: u32) -> Result<HBITMAP, HRESULT> {
    let img =
        image::load_from_memory_with_format(png, image::ImageFormat::Png).map_err(|_| E_FAIL)?;
    let size = cx.clamp(16, 1024);
    let rgba = if img.width() == size && img.height() == size {
        img.to_rgba8()
    } else {
        let resized = img.resize(size, size, FilterType::Lanczos3);
        resized.to_rgba8()
    };
    let w = rgba.width() as i32;
    let h = rgba.height() as i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0, // BI_RGB
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [0],
    };
    let mut bits_ptr: *mut u8 = ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(
            ptr::null_mut(),
            &bmi,
            0, /* DIB_RGB_COLORS */
            &mut bits_ptr,
            ptr::null_mut(),
            0,
        )
    };
    if hbmp.is_null() || bits_ptr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let src = rgba.as_raw();
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr, (w as usize) * (h as usize) * 4) };
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = s[3] as u32;
        d[0] = ((s[2] as u32 * a + 127) / 255) as u8;
        d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
        d[2] = ((s[0] as u32 * a + 127) / 255) as u8;
        d[3] = a as u8;
    }
    Ok(hbmp)
}

// ---- Реализация COM-объекта ThumbObject (IThumbnailProvider + IInitializeWithStream) ----

#[repr(C)]
struct IThumbnailProviderVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    GetThumbnail: unsafe extern "system" fn(*mut c_void, u32, *mut HBITMAP, *mut u32) -> HRESULT,
}

#[repr(C)]
struct IInitializeWithStreamVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    Initialize: unsafe extern "system" fn(*mut c_void, *mut c_void, u32) -> HRESULT,
}

#[repr(C)]
struct ThumbObject {
    vtbl_thumb: *const IThumbnailProviderVtbl,
    vtbl_stream: *const IInitializeWithStreamVtbl,
    ref_count: AtomicU32,
    png_bytes: Mutex<Option<Vec<u8>>>,
}

static THUMB_VTBL: IThumbnailProviderVtbl = IThumbnailProviderVtbl {
    QueryInterface: thumb_qi,
    AddRef: thumb_addref,
    Release: thumb_release,
    GetThumbnail: thumb_get_thumbnail,
};

static STREAM_VTBL: IInitializeWithStreamVtbl = IInitializeWithStreamVtbl {
    QueryInterface: stream_qi,
    AddRef: stream_addref,
    Release: stream_release,
    Initialize: stream_initialize,
};

impl ThumbObject {
    fn new_ptr() -> *mut Self {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
        Box::into_raw(Box::new(Self {
            vtbl_thumb: &THUMB_VTBL,
            vtbl_stream: &STREAM_VTBL,
            ref_count: AtomicU32::new(1),
            png_bytes: Mutex::new(None),
        }))
    }
}

unsafe fn qi_impl(obj: *mut ThumbObject, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    let iid = *riid;
    if iid == IID_IUNKNOWN || iid == IID_ITHUMBNAIL_PROVIDER {
        *ppv = &raw mut (*obj).vtbl_thumb as *mut c_void;
    } else if iid == IID_IINITIALIZE_WITH_STREAM {
        *ppv = &raw mut (*obj).vtbl_stream as *mut c_void;
    } else {
        return E_NOINTERFACE;
    }
    (*obj).ref_count.fetch_add(1, Ordering::SeqCst);
    S_OK
}

unsafe fn addref_impl(obj: *mut ThumbObject) -> u32 {
    (*obj).ref_count.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe fn release_impl(obj: *mut ThumbObject) -> u32 {
    let prev = (*obj).ref_count.fetch_sub(1, Ordering::SeqCst);
    let left = prev - 1;
    if left == 0 {
        drop(Box::from_raw(obj));
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
    }
    left
}

unsafe extern "system" fn thumb_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_impl(this as *mut ThumbObject, riid, ppv)
}

unsafe extern "system" fn thumb_addref(this: *mut c_void) -> u32 {
    addref_impl(this as *mut ThumbObject)
}

unsafe extern "system" fn thumb_release(this: *mut c_void) -> u32 {
    release_impl(this as *mut ThumbObject)
}

unsafe extern "system" fn thumb_get_thumbnail(
    this: *mut c_void,
    cx: u32,
    phbmp: *mut HBITMAP,
    pdw_alpha: *mut u32,
) -> HRESULT {
    if phbmp.is_null() || pdw_alpha.is_null() {
        return E_INVALIDARG;
    }
    *phbmp = ptr::null_mut();
    *pdw_alpha = 0;
    let obj = &*(this as *const ThumbObject);
    let Ok(guard) = obj.png_bytes.lock() else {
        return E_FAIL;
    };
    let Some(png) = guard.as_deref() else {
        // Если в старом .ms3d нет встроенной миниатюры — Проводник покажет стандартную DefaultIcon (.ms3d).
        return E_FAIL;
    };
    match png_to_hbitmap(png, cx) {
        Ok(hbmp) => {
            *phbmp = hbmp;
            *pdw_alpha = WTSAT_ARGB;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn obj_from_stream_iface(this: *mut c_void) -> *mut ThumbObject {
    (this as *mut u8).sub(offset_of!(ThumbObject, vtbl_stream)) as *mut ThumbObject
}

unsafe extern "system" fn stream_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_impl(obj_from_stream_iface(this), riid, ppv)
}

unsafe extern "system" fn stream_addref(this: *mut c_void) -> u32 {
    addref_impl(obj_from_stream_iface(this))
}

unsafe extern "system" fn stream_release(this: *mut c_void) -> u32 {
    release_impl(obj_from_stream_iface(this))
}

unsafe extern "system" fn stream_initialize(
    this: *mut c_void,
    pstream: *mut c_void,
    _grf_mode: u32,
) -> HRESULT {
    let obj = &*obj_from_stream_iface(this);
    let data = match read_all_stream(pstream) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if let Ok(mut guard) = obj.png_bytes.lock() {
        *guard = extract_thumbnail_png(&data);
    }
    S_OK
}

// ---- IClassFactory ----

#[repr(C)]
struct IClassFactoryVtbl {
    QueryInterface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    AddRef: unsafe extern "system" fn(*mut c_void) -> u32,
    Release: unsafe extern "system" fn(*mut c_void) -> u32,
    CreateInstance: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
    LockServer: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
}

#[repr(C)]
struct ClassFactory {
    vtbl: *const IClassFactoryVtbl,
}

unsafe impl Sync for ClassFactory {}

static CLASS_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    QueryInterface: cf_qi,
    AddRef: cf_addref,
    Release: cf_release,
    CreateInstance: cf_create_instance,
    LockServer: cf_lock_server,
};

static CLASS_FACTORY: ClassFactory = ClassFactory {
    vtbl: &CLASS_FACTORY_VTBL,
};

unsafe extern "system" fn cf_qi(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    let iid = *riid;
    if iid == IID_IUNKNOWN || iid == IID_ICLASS_FACTORY {
        *ppv = this;
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn cf_addref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn cf_release(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    punk_outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let obj = ThumbObject::new_ptr();
    let hr = qi_impl(obj, riid, ppv);
    release_impl(obj);
    hr
}

unsafe extern "system" fn cf_lock_server(_this: *mut c_void, lock: i32) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::SeqCst);
    } else {
        SERVER_LOCKS.fetch_sub(1, Ordering::SeqCst);
    }
    S_OK
}

// ---- Экспорты COM DLL ----

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    *ppv = ptr::null_mut();
    if *rclsid != CLSID_MYSOLID3D_THUMB {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    cf_qi(
        &CLASS_FACTORY as *const ClassFactory as *mut c_void,
        riid,
        ppv,
    )
}

#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::SeqCst) == 0 && SERVER_LOCKS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "shlwapi")]
    extern "system" {
        fn SHCreateMemStream(pInit: *const u8, cbInit: u32) -> *mut c_void;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn DeleteObject(ho: HBITMAP) -> i32;
        fn GetObjectW(h: HBITMAP, c: i32, pv: *mut c_void) -> i32;
    }

    #[repr(C)]
    struct BITMAP {
        bmType: i32,
        bmWidth: i32,
        bmHeight: i32,
        bmWidthBytes: i32,
        bmPlanes: u16,
        bmBitsPixel: u16,
        bmBits: *mut c_void,
    }

    #[test]
    fn com_thumbnail_provider_renders_hbitmap_from_ms3d_stream() {
        // Кодируем валидный 4×4 RGBA PNG и оборачиваем как поле "thumbnail_png" внутри .ms3d JSON.
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([200, 100, 50, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b64 = String::new();
        for ch in png.chunks(3) {
            let v = ((ch[0] as u32) << 16)
                | ((ch.get(1).copied().unwrap_or(0) as u32) << 8)
                | (ch.get(2).copied().unwrap_or(0) as u32);
            b64.push(B64[((v >> 18) & 63) as usize] as char);
            b64.push(B64[((v >> 12) & 63) as usize] as char);
            b64.push(if ch.len() > 1 {
                B64[((v >> 6) & 63) as usize] as char
            } else {
                '='
            });
            b64.push(if ch.len() > 2 {
                B64[(v & 63) as usize] as char
            } else {
                '='
            });
        }
        let json = format!(r#"{{"features":[],"thumbnail_png":"{b64}"}}"#);

        unsafe {
            let mut factory: *mut c_void = ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MYSOLID3D_THUMB, &IID_ICLASS_FACTORY, &mut factory),
                S_OK
            );
            let cf = &*(factory as *const ClassFactory);

            let mut init_stream: *mut c_void = ptr::null_mut();
            assert_eq!(
                ((*cf.vtbl).CreateInstance)(
                    factory,
                    ptr::null_mut(),
                    &IID_IINITIALIZE_WITH_STREAM,
                    &mut init_stream
                ),
                S_OK
            );
            let stream_vtbl = &**(init_stream as *const *const IInitializeWithStreamVtbl);
            let pstream = SHCreateMemStream(json.as_ptr(), json.len() as u32);
            assert!(!pstream.is_null());
            assert_eq!((stream_vtbl.Initialize)(init_stream, pstream, 0), S_OK);
            let st_ref = &*(pstream as *const IStream);
            ((*st_ref.vtbl).Release)(pstream);

            let mut thumb_prov: *mut c_void = ptr::null_mut();
            assert_eq!(
                (stream_vtbl.QueryInterface)(
                    init_stream,
                    &IID_ITHUMBNAIL_PROVIDER,
                    &mut thumb_prov
                ),
                S_OK
            );
            let tp_vtbl = &**(thumb_prov as *const *const IThumbnailProviderVtbl);
            let mut hbmp: HBITMAP = ptr::null_mut();
            let mut alpha = 0u32;
            assert_eq!(
                (tp_vtbl.GetThumbnail)(thumb_prov, 96, &mut hbmp, &mut alpha),
                S_OK
            );
            assert_eq!(alpha, WTSAT_ARGB);
            assert!(!hbmp.is_null());

            let mut bm: BITMAP = std::mem::zeroed();
            assert_ne!(
                GetObjectW(
                    hbmp,
                    std::mem::size_of::<BITMAP>() as i32,
                    &mut bm as *mut _ as *mut c_void
                ),
                0
            );
            assert_eq!((bm.bmWidth, bm.bmHeight, bm.bmBitsPixel), (96, 96, 32));
            DeleteObject(hbmp);

            (tp_vtbl.Release)(thumb_prov);
            (stream_vtbl.Release)(init_stream);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
