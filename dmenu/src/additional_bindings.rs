pub mod fontconfig {
    #![allow(non_upper_case_globals)]
    #![allow(non_camel_case_types)]
    #![allow(non_snake_case)]

    use fontconfig::fontconfig::FcBool;
    use libc::c_char;

    pub const FcTrue: FcBool = 1;
    pub const FcFalse: FcBool = 0;
    pub const FC_SCALABLE: *const c_char = b"scalable\0".as_ptr() as *const c_char;
    pub const FC_CHARSET: *const c_char = b"charset\0".as_ptr() as *const c_char;
    pub const FC_COLOR: *const c_char = b"color\0".as_ptr() as *const c_char;
    pub const FC_FAMILY: *mut c_char = b"family\0".as_ptr() as *mut c_char;
}

pub mod xlib {
    #![allow(non_upper_case_globals)]
    #![allow(non_camel_case_types)]
    #![allow(non_snake_case)]

    use libc::c_char;

    pub const XNInputStyle: *const c_char = b"inputStyle\0".as_ptr() as *const c_char;
    pub const XNClientWindow: *const c_char = b"clientWindow\0".as_ptr() as *const c_char;
    pub const XNFocusWindow: *const c_char = b"focusWindow\0".as_ptr() as *const c_char;
}
