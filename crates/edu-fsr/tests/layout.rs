//! Compares the Rust structures with AMD's C headers. Needs a C++ compiler and `FFX_VK_LINUX`, a checkout of ffx-vk-linux.
use edu_fsr::abi::*;
use std::mem::{offset_of, size_of};

#[test]
fn same_layout_as_the_headers() {
    let Some(source) = std::env::var_os("FFX_VK_LINUX") else {
        eprintln!("NOT CHECKED: FFX_VK_LINUX is not set");
        return;
    };
    let source = std::path::PathBuf::from(source).join("third_party/ffx");
    macro_rules! list { ($($c:literal $rust:ty { $($cf:literal $rf:ident),* })*) => {{
        let mut code = String::from("#define __declspec(x)\n#include <cstdio>\n#include <cstddef>\n#include <vulkan/vulkan.h>\n#include \"ffx_api.h\"\n#include \"ffx_upscale.h\"\n#include \"vk/ffx_api_vk.h\"\n#include \"ffx_framegeneration.h\"\n#include \"vk/ffx_api_framegeneration_vk.h\"\n#include \"ffx_vk_linux_stats.h\"\nint main() {\n");
        let mut ours: Vec<usize> = vec![];
        $( code += &format!("printf(\"%zu\\n\", sizeof({}));\n", $c); ours.push(size_of::<$rust>());
           $( code += &format!("printf(\"%zu\\n\", offsetof({}, {}));\n", $c, $cf); ours.push(offset_of!($rust, $rf)); )* )*
        (code, ours)
    }}}
    let (mut code, mut ours) = list! {
        "ffxApiHeader" Header { "type" kind, "pNext" next }
        "ffxCreateContextDescUpscaleVersion" UpscaleVersion { "version" version }
        "ffxOverrideVersion" Override { "versionId" version }
        "ffxQueryGetProviderVersion" Provider { "versionId" version, "versionName" name }
        "ffxCreateBackendVKDesc" Backend { "deviceContext.vkDevice" device, "deviceContext.vkPhysicalDevice" physical, "deviceContext.vkDeviceProcAddr" proc_addr }
        "ffxCreateContextDescUpscale" CreateUpscale { "flags" flags, "maxRenderSize" max_render, "maxUpscaleSize" max_upscale, "fpMessage" message }
        "FfxApiResource" Resource { "resource" handle, "description.type" kind, "description.format" format, "description.width" width, "description.height" height, "description.depth" depth, "description.mipCount" mips, "description.flags" flags, "description.usage" usage, "state" state }
        "ffxDispatchDescUpscale" Dispatch { "commandList" commands, "color" color, "depth" depth, "motionVectors" motion, "exposure" exposure, "reactive" reactive, "transparencyAndComposition" transparency, "output" output, "jitterOffset" jitter, "motionVectorScale" motion_scale, "renderSize" render, "upscaleSize" upscale, "enableSharpening" sharpen, "sharpness" sharpness, "frameTimeDelta" milliseconds, "preExposure" pre_exposure, "reset" reset, "cameraNear" near, "cameraFar" far, "cameraFovAngleVertical" fov, "viewSpaceToMetersFactor" meters, "flags" flags }
        "ffxQueryDescUpscaleGetJitterPhaseCount" Phases { "renderWidth" render_width, "displayWidth" display_width, "pOutPhaseCount" count }
        "ffxQueryDescUpscaleGetJitterOffset" Jitter { "index" index, "phaseCount" phases, "pOutX" x, "pOutY" y }
        "FfxApiRect2D" Rect { "left" left, "top" top, "width" width, "height" height }
        "VkDeviceContext" DeviceContext { "vkDevice" device, "vkPhysicalDevice" physical, "vkDeviceProcAddr" proc_addr }
        "ffxQueryDescGetVersions" Versions { "createDescType" creates, "device" device, "outputCount" count, "versionIds" ids, "versionNames" names }
        "ffxCreateContextDescFrameGenerationVersion" UpscaleVersion { "version" version }
        "ffxCreateContextDescFrameGenerationSwapChainVersionVK" UpscaleVersion { "version" version }
        "ffxCreateContextDescFrameGeneration" CreateGeneration { "flags" flags, "displaySize" display, "maxRenderSize" max_render, "backBufferFormat" format }
        "ffxConfigureDescFrameGeneration" Configure { "swapChain" swapchain, "presentCallback" present, "presentCallbackUserContext" present_user, "frameGenerationCallback" generate, "frameGenerationCallbackUserContext" generate_user, "frameGenerationEnabled" enabled, "allowAsyncWorkloads" allow_async, "HUDLessColor" without_hud, "flags" flags, "onlyPresentGenerated" only_generated, "generationRect" area, "frameID" frame }
        "ffxDispatchDescFrameGeneration" DispatchGeneration { "commandList" commands, "presentColor" present, "outputs" outputs, "numGeneratedFrames" count, "reset" reset, "backbufferTransferFunction" transfer, "minMaxLuminance" luminance, "generationRect" area, "frameID" frame }
        "ffxDispatchDescFrameGenerationPrepareV2" Prepare { "frameID" frame, "flags" flags, "commandList" commands, "renderSize" render, "jitterOffset" jitter, "motionVectorScale" motion_scale, "frameTimeDelta" milliseconds, "reset" reset, "cameraNear" near, "cameraFar" far, "cameraFovAngleVertical" fov, "viewSpaceToMetersFactor" meters, "depth" depth, "motionVectors" motion, "cameraPosition" position, "cameraUp" up, "cameraRight" right, "cameraForward" forward }
        "VkQueueInfoFFXAPI" QueueInfo { "queue" queue, "familyIndex" family, "submitFunc" submit }
        "ffxCreateContextDescFrameGenerationSwapChainVK" CreateScreen { "physicalDevice" physical, "device" device, "swapchain" swapchain, "allocator" allocator, "createInfo" info, "gameQueue" game, "asyncComputeQueue" compute, "presentQueue" present, "imageAcquireQueue" acquire }
        "ffxQueryDescSwapchainReplacementFunctionsVK" ScreenFunctions { "pOutCreateSwapchainFFXAPI" create, "pOutDestroySwapchainFFXAPI" destroy, "pOutGetSwapchainImagesKHR" images, "pOutAcquireNextImageKHR" acquire, "pOutQueuePresentKHR" present, "pOutSetHdrMetadataEXT" hdr, "pOutGetLastPresentCountFFXAPI" presents }
        "ffxDispatchDescFrameGenerationSwapChainWaitForPresentsVK" Header {}
        "FfxvkStats" Stats { "realPresents" presents, "realPresentErrors" present_errors, "cpuWaits" waits, "cpuWaitTimeouts" wait_timeouts, "cpuWaitMaxNs" longest_wait_ns, "refusals" refusals }
    };
    for (name, value) in [
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE", UPSCALE),
        ("FFX_API_DISPATCH_DESC_TYPE_UPSCALE", DISPATCH_UPSCALE),
        ("FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTERPHASECOUNT", QUERY_PHASES),
        ("FFX_API_QUERY_DESC_TYPE_UPSCALE_GETJITTEROFFSET", QUERY_JITTER),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE_VERSION", UPSCALE_VERSION),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_VK", BACKEND_VK),
        ("FFX_API_DESC_TYPE_OVERRIDE_VERSION", OVERRIDE_VERSION),
        ("FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION", QUERY_PROVIDER),
        ("FFX_UPSCALER_VERSION", API_VERSION as u64),
        ("FFX_UPSCALE_ENABLE_HIGH_DYNAMIC_RANGE", HIGH_DYNAMIC_RANGE as u64),
        ("FFX_UPSCALE_ENABLE_AUTO_EXPOSURE", AUTO_EXPOSURE as u64),
        ("FFX_API_RESOURCE_STATE_UNORDERED_ACCESS", STATE_UNORDERED_ACCESS as u64),
        ("FFX_API_RESOURCE_STATE_COMPUTE_READ", STATE_COMPUTE_READ as u64),
        ("FFX_API_RESOURCE_USAGE_RENDERTARGET", USAGE_RENDER_TARGET as u64),
        ("FFX_API_RESOURCE_USAGE_UAV", USAGE_UAV as u64),
        ("FFX_API_RESOURCE_TYPE_TEXTURE2D", TEXTURE_2D as u64),
        ("FFX_API_SURFACE_FORMAT_R16G16B16A16_FLOAT", FORMAT_RGBA16F as u64),
        ("FFX_API_SURFACE_FORMAT_R16G16_FLOAT", FORMAT_RG16F as u64),
        ("FFX_API_SURFACE_FORMAT_R32_FLOAT", FORMAT_R32F as u64),
        ("FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM", FORMAT_RGBA8 as u64),
        ("FFX_API_SURFACE_FORMAT_B8G8R8A8_UNORM", FORMAT_BGRA8 as u64),
        ("FFX_API_BACKBUFFER_TRANSFER_FUNCTION_SRGB", 0),
        ("FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY", NO_SCREEN as u64),
        ("FFX_API_QUERY_DESC_TYPE_GET_VERSIONS", QUERY_VERSIONS),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION", GENERATION),
        ("FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION", CONFIGURE_GENERATION),
        ("FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION", DISPATCH_GENERATION),
        ("FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2", DISPATCH_PREPARE),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION_VERSION", GENERATION_VERSION),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_FGSWAPCHAIN_VK", SCREEN),
        ("FFX_API_QUERY_DESC_TYPE_FGSWAPCHAIN_FUNCTIONS_VK", QUERY_SCREEN_FUNCTIONS),
        ("FFX_API_DISPATCH_DESC_TYPE_FGSWAPCHAIN_WAIT_FOR_PRESENTS_VK", WAIT_FOR_PRESENTS),
        ("FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATIONSWAPCHAIN_VERSION_VK", SCREEN_VERSION),
        ("FFX_FRAMEGENERATION_VERSION", GENERATION_API_VERSION as u64),
        ("FFX_FRAMEGENERATION_SWAPCHAIN_VK_VERSION", SCREEN_API_VERSION as u64),
    ] {
        code += &format!("printf(\"%zu\\n\", (size_t)({name}));\n");
        ours.push(value as usize);
    }
    code += "}\n";
    let folder = std::env::temp_dir().join(format!("edu-fsr-layout-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("a.cpp"), code).unwrap();
    let built = std::process::Command::new("c++")
        .args(["-std=c++20", "-w", "-I"])
        .arg(source.join("api/include"))
        .arg("-I")
        .arg(source.join("upscalers/include"))
        .arg("-I")
        .arg(source.join("framegeneration/include"))
        .arg("-I")
        .arg(source.join("../../include"))
        .arg(folder.join("a.cpp"))
        .arg("-o")
        .arg(folder.join("a"))
        .status()
        .unwrap();
    assert!(built.success());
    let out = std::process::Command::new(folder.join("a")).output().unwrap();
    let theirs: Vec<usize> = String::from_utf8(out.stdout).unwrap().lines().map(|l| l.parse().unwrap()).collect();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(ours, theirs);
    assert!(theirs.len() > 180, "{}", theirs.len());
}
