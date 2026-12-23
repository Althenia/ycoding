#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub uid: String,
    pub name: String,
}

pub fn parse_outputs(text: &str) -> Vec<OutputDevice> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(uid, name)| !uid.is_empty() && !name.trim().is_empty())
        .map(|(uid, name)| OutputDevice {
            uid: uid.to_owned(),
            name: name.trim().to_owned(),
        })
        .collect()
}

#[cfg(target_os = "macos")]
mod device {
    use std::ffi::{CStr, CString, c_char};

    unsafe extern "C" {
        fn yc_voice_prefer_output(uid: *const c_char);
        fn yc_voice_outputs(buffer: *mut c_char, size: u32) -> bool;
        fn yc_voice_preferred_output(buffer: *mut c_char, size: u32) -> bool;
    }

    fn read(size: usize, fill: unsafe extern "C" fn(*mut c_char, u32) -> bool) -> Option<String> {
        let mut buffer = vec![0u8; size];
        if !unsafe { fill(buffer.as_mut_ptr().cast(), buffer.len() as u32) } {
            return None;
        }
        CStr::from_bytes_until_nul(&buffer)
            .ok()
            .map(|text| text.to_string_lossy().into_owned())
    }

    pub fn outputs() -> String {
        read(16 * 1024, yc_voice_outputs).unwrap_or_default()
    }

    pub fn preferred() -> Option<String> {
        read(1024, yc_voice_preferred_output)
    }

    pub fn prefer(uid: Option<&str>) {
        let uid = uid.and_then(|uid| CString::new(uid).ok());
        unsafe { yc_voice_prefer_output(uid.as_ref().map_or(std::ptr::null(), |uid| uid.as_ptr())) }
    }
}

#[cfg(not(target_os = "macos"))]
mod device {
    pub fn outputs() -> String {
        String::new()
    }

    pub fn preferred() -> Option<String> {
        None
    }

    pub fn prefer(_: Option<&str>) {}
}

pub fn output_devices() -> Vec<OutputDevice> {
    parse_outputs(&device::outputs())
}

pub fn preferred_output() -> Option<String> {
    device::preferred()
}

pub fn prefer_output(uid: Option<&str>) {
    device::prefer(uid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lines_become_devices_and_broken_lines_are_dropped() {
        assert_eq!(
            parse_outputs(
                "BuiltInSpeakerDevice\tMacBook Pro Speakers\nbroken\n\tNo uid\nusb-1\t \n"
            ),
            vec![OutputDevice {
                uid: "BuiltInSpeakerDevice".into(),
                name: "MacBook Pro Speakers".into(),
            }]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_device_is_never_reported_as_the_one_in_use() {
        prefer_output(Some("ycoding-test-no-such-device"));
        assert_eq!(preferred_output(), None);
        prefer_output(None);
        assert_eq!(preferred_output(), None);
    }
}
