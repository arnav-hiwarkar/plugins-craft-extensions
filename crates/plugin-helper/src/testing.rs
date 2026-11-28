#![allow(unsafe_code)]

use craft_plugin::RasterCall;
use craft_plugin::{Call, Outcome, Pixel, Plugin};

use crate::abi::{Respond, host_call, invoke};

pub fn dispatch(plugin: &Plugin, request: &[u8], pixels: &mut [Pixel], respond: &mut Respond<'_>) -> Vec<u8> {
    let uses_addresses = match serde_json::from_slice::<Call>(request) {
        Ok(Call::Raster(RasterCall::Render { frame, .. })) => frame.spread,
        Ok(Call::Raster(RasterCall::Pass { spread, .. })) => spread,
        _ => false,
    };
    if uses_addresses {
        return serde_json::to_vec(&Outcome::<()>::Err("the host sends pixel buffers by value".into())).unwrap_or_default();
    }
    unsafe extern "C" fn free(ptr: *mut u8, len: usize) {
        // SAFETY: invoke frees only blocks returned by the SDK with the original length.
        unsafe { craft_plugin::abi::free_bytes(ptr, len) }
    }
    extern "C" fn alloc(len: usize) -> *mut u8 {
        craft_plugin::abi::alloc_bytes(len)
    }
    craft_plugin::abi::set_host(host_call);
    invoke(request, pixels, respond, (alloc, free), |ctx, req, req_len, pixels, pixels_len, out| {
        // SAFETY: invoke keeps the context, slices and out pointer valid and aligned until the call returns.
        unsafe { craft_plugin::abi::entry(|| plugin, ctx, req, req_len, pixels, pixels_len, out) }
    })
}
