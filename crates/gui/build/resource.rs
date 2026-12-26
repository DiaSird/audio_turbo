//! Writes a compiled Windows resource file (`.res`) with the application icon
//! and version information, so that no resource compiler (`rc.exe` from the
//! Windows SDK) is needed. `link.exe` accepts such a file as an input.
//!
//! Format: <https://learn.microsoft.com/windows/win32/menurc/resource-file-formats>

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const LANG_EN_US: u16 = 0x0409;
const CODEPAGE_UTF16: u16 = 1200;

/// `pngs` are the icon images with their sizes, `strings` the entries of the
/// version information.
pub fn build_res(pngs: &[(u32, Vec<u8>)], version: [u16; 4], strings: &[(&str, &str)]) -> Vec<u8> {
    let mut res = Vec::new();
    // An empty entry marks the 32-bit format.
    push_resource(&mut res, 0, 0, &[]);

    // The group is an .ico directory that refers to its images by resource id.
    let mut group = Vec::new();
    push_u16s(&mut group, &[0, 1, pngs.len() as u16]); // reserved, type icon, count
    for (id, (size, png)) in (1_u16..).zip(pngs) {
        let dim = if *size >= 256 { 0 } else { *size as u8 }; // 0 means 256
        group.extend_from_slice(&[dim, dim, 0, 0]); // width, height, colors, reserved
        push_u16s(&mut group, &[1, 32]); // planes, bits per pixel
        group.extend_from_slice(&(png.len() as u32).to_le_bytes());
        push_u16s(&mut group, &[id]);
        push_resource(&mut res, RT_ICON, id, png);
    }
    push_resource(&mut res, RT_GROUP_ICON, 1, &group);
    push_resource(&mut res, RT_VERSION, 1, &version_info(version, strings));
    res
}

fn push_u16s(out: &mut Vec<u8>, values: &[u16]) {
    out.extend(values.iter().flat_map(|v| v.to_le_bytes()));
}

fn align4(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

fn push_resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    let language = if kind == 0 { 0 } else { LANG_EN_US };
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32_u32.to_le_bytes()); // header size
    push_u16s(out, &[0xffff, kind, 0xffff, id]); // 0xffff: a number, not a name
    push_u16s(out, &[0, 0, 0, language]); // data version (u32), memory flags, language
    out.extend_from_slice(&[0; 8]); // version, characteristics
    out.extend_from_slice(data);
    align4(out);
}

/// One node of the version information tree. `value_len` is in bytes for
/// binary values and in UTF-16 units for text.
fn node(key: &str, value: &[u8], value_len: usize, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    push_u16s(&mut out, &[0, value_len as u16, u16::from(text)]);
    out.extend(utf16z(key));
    align4(&mut out);
    out.extend_from_slice(value);
    for child in children {
        align4(&mut out);
        out.extend_from_slice(child);
    }
    let len = (out.len() as u16).to_le_bytes();
    out[..2].copy_from_slice(&len);
    out
}

/// Zero-terminated UTF-16.
fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn version_info([major, minor, patch, build]: [u16; 4], strings: &[(&str, &str)]) -> Vec<u8> {
    let high = u32::from(major) << 16 | u32::from(minor);
    let low = u32::from(patch) << 16 | u32::from(build);
    let fixed: Vec<u8> = [
        0xfeef_04bd, // signature
        0x0001_0000, // structure version
        high,        // file version
        low,
        high, // product version
        low,
        0x3f,        // valid flags
        0,           // flags
        0x0004_0004, // Windows NT, 32-bit API
        1,           // application
        0,
        0,
        0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let entries: Vec<_> = strings
        .iter()
        .map(|(k, v)| node(k, &utf16z(v), v.encode_utf16().count() + 1, true, &[]))
        .collect();
    let table = format!("{LANG_EN_US:04x}{CODEPAGE_UTF16:04x}");
    let mut translation = Vec::new();
    push_u16s(&mut translation, &[LANG_EN_US, CODEPAGE_UTF16]);
    node(
        "VS_VERSION_INFO",
        &fixed,
        fixed.len(),
        false,
        &[
            node(
                "StringFileInfo",
                &[],
                0,
                true,
                &[node(&table, &[], 0, true, &entries)],
            ),
            node(
                "VarFileInfo",
                &[],
                0,
                true,
                &[node("Translation", &translation, 4, false, &[])],
            ),
        ],
    )
}
