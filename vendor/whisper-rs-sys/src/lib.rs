#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

// toolcrab: links the ggml that whisper.cpp is built against.
use llama_cpp_sys_2 as _;
