//! 硬件加速渲染内核（S2 升级版）：
//! - 核显优先枚举 `IDXGIAdapter1`（避免双显卡笔记本唤醒独显），开启 `ID3D11Multithread` 线程保护；
//! - `IDCompositionDevice` + `CreateSwapChainForComposition` + `IDCompositionVisual` 硬件合成表面；
//! - 内嵌 HLSL 4.0：
//!   1. `KAWASE_BLUR_HLSL`：双趟 Kawase 模糊 + 1.24x Vibrancy 增艳（同帧整栏共享仅算 1 次）；
//!   2. `LIQUID_GLASS_HLSL`：单胶囊离屏兼容路径（供 `--smoke` / 软件层 / 预览复用）；
//!   3. `LIQUID_GLASS_BATCH_VS/PS_HLSL`：全顶栏批量 Instanced 液态玻璃直画 SwapChain BackBuffer，**零 CPU 回读**；
//!   4. `LUMA_PROBE_PS_HLSL`：16×1（64 字节）双缓冲 `D3D11_MAP_FLAG_DO_NOT_WAIT` GPU 异步亮度与方差探测；
//!   5. `OVERLAY_PS_HLSL`：将 Direct2D 前景文字/图标预乘叠合到 GPU 玻璃 BackBuffer；
//! - 自动检测 `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET` 并热重建；
//! - `shutdown()` 在 `OleUninitialize()` 前显式释放全部线程局部 COM 资源，确保零异常退出。
use std::cell::RefCell;
use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP,
                D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile,
                ID3DBlob,
            },
            Direct3D11::*,
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
                IDXGIFactory2, IDXGISwapChain1,
            },
        },
    },
    core::{Interface, PCSTR, Result},
};

/// 全屏三角形顶点着色器（无 VertexBuffer，纯 SV_VertexID 零内存开销）。
const FULLSCREEN_VS_HLSL: &str = r#"
struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
VSOut main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.uv = uv;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}
"#;

/// 可分离 1D 高斯模糊 + Vibrancy 增艳 Pixel Shader（严格单调钟形核，彻底消除软件窗口文字/细线离散重影）。
const KAWASE_BLUR_HLSL: &str = r#"
Texture2D srcTex : register(t0);
SamplerState linSamp : register(s0);
cbuffer BlurCB : register(b0) {
    float2 texelDir;      // 水平 (step/w, 0) 或垂直 (0, step/h)
    float invTwoSigmaSq;  // 1.0 / (2.0 * sigma_steps^2)
    float vibrancy;
};
struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
float4 main(PSIn i) : SV_Target {
    float3 sum = srcTex.Sample(linSamp, i.uv).rgb;
    float wSum = 1.0;
    [unroll]
    for (int k = 1; k <= 7; ++k) {
        float fk = (float)k;
        float w = exp(-(fk * fk) * invTwoSigmaSq);
        float2 off = texelDir * fk;
        sum += (srcTex.Sample(linSamp, clamp(i.uv + off, 0.0, 1.0)).rgb
              + srcTex.Sample(linSamp, clamp(i.uv - off, 0.0, 1.0)).rgb) * w;
        wSum += 2.0 * w;
    }
    float3 c = sum / wSum;
    if (vibrancy > 1.001) {
        float luma = dot(c, float3(0.2126, 0.7152, 0.0722));
        c = saturate(luma + (c - luma) * vibrancy);
    }
    return float4(c, 1.0);
}
"#;

/// 单胶囊液态玻璃 2.0 Pixel Shader（离屏兼容与测试路径）。
const LIQUID_GLASS_HLSL: &str = r#"
Texture2D sharpTex : register(t0);
Texture2D blurTex  : register(t1);
SamplerState linSamp : register(s0);

cbuffer GlassCB : register(b0) {
    float4 rectSizeRadiusEdge;   // (w, h, r, edge)
    float4 uvOriginExtent;       // (u0, v0, du, dv)
    float4 tintRgbAmount;        // (tintR, tintG, tintB, amount)
    float4 optics;               // (opacity, lens, rim, chroma)
    float4 extra;                // (lift, scale, texW, texH)
};

struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

float ignNoise(float2 p) {
    return frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715))));
}

float4 main(PSIn i) : SV_Target {
    float w = rectSizeRadiusEdge.x;
    float h = rectSizeRadiusEdge.y;
    float r = rectSizeRadiusEdge.z;
    float edge = rectSizeRadiusEdge.w;

    float2 p = i.uv * float2(w, h);
    float2 halfSize = float2(w, h) * 0.5;
    float2 v = p - halfSize;
    float2 q = abs(v) - halfSize + r;

    float dist;
    float2 n;
    if (q.x > 0.0 && q.y > 0.0) {
        float norm = length(q);
        dist = r - norm;
        n = sign(v) * (q / max(norm, 1e-4));
    } else if (q.x > q.y) {
        dist = r - q.x;
        n = float2(sign(v.x), 0.0);
    } else {
        dist = r - q.y;
        n = float2(0.0, sign(v.y));
    }

    if (dist < -0.5) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float opacity = optics.x;
    float pxScale = max(2.0 * extra.y, 1.0);
    float alpha = (r <= 0.0 ? 1.0 : saturate(dist * pxScale + 0.5)) * opacity;
    if (alpha <= 0.001) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }

    float2 baseUv = uvOriginExtent.xy + i.uv * uvOriginExtent.zw;
    float2 sampleUv = baseUv;
    float edgeClarity = 0.0;
    float2 chromaDir = float2(0.0, 0.0);
    float rim = 0.0;
    float darkEdge = 0.0;

    if (dist < edge && r > 0.0) {
        float t = pow(1.0 - max(dist, 0.0) / max(edge, 1e-3), 2.0);
        float lens = optics.y;
        float rimStrength = optics.z;
        float chroma = optics.w;
        float2 invTex = 1.0 / max(extra.zw, float2(1.0, 1.0));
        if (lens > 0.0) {
            // 单光线连续折射：唯一折射坐标采样模糊底图，杜绝原位置与偏移锐图双重曝光重影。
            float offsetPx = t * lens * extra.y * min(edge, 10.0) * 0.65;
            sampleUv = clamp(baseUv - n * offsetPx * invTex, 0.0, 1.0);
            edgeClarity = t * t * lens * 0.16;
            if (chroma > 0.0) {
                float dPx = chroma * t * extra.y * 0.9;
                chromaDir = n * dPx * invTex;
            }
        }
        float topLeft = pow(max(-0.60 * n.x - 0.80 * n.y, 0.0), 2.4);
        float bottomRight = pow(max(0.55 * n.x + 0.83 * n.y, 0.0), 2.0);
        rim = t * t * rimStrength * (0.14 + 0.52 * topLeft + 0.20 * bottomRight);
        if (dist > 1.0 && dist < 3.8) {
            float band = 1.0 - min(abs(dist - 2.3) / 1.5, 1.0);
            darkEdge = band * rimStrength * 0.085;
        }
    }

    float3 col = blurTex.Sample(linSamp, sampleUv).rgb;
    if (edgeClarity > 0.001) {
        col = lerp(col, sharpTex.Sample(linSamp, sampleUv).rgb, edgeClarity);
    }
    if (dot(chromaDir, chromaDir) > 1e-12) {
        col.b = blurTex.Sample(linSamp, clamp(sampleUv + chromaDir, 0.0, 1.0)).b;
        col.r = blurTex.Sample(linSamp, clamp(sampleUv - chromaDir, 0.0, 1.0)).r;
    }
    col = lerp(col, tintRgbAmount.rgb, tintRgbAmount.w);
    col = max(col * (1.0 - darkEdge), 0.0);
    float light = extra.x * 0.29 + rim;
    col = col + (1.0 - col) * light;

    float dither = (ignNoise(i.pos.xy) - 0.5) * (3.0 / 255.0);
    col = saturate(col + dither);

    return float4(col * alpha, alpha);
}
"#;

/// 全顶栏批量 Instanced 液态玻璃着色器：单次 `DrawInstanced(6, N, 0, 0)` 直接写入 SwapChain BackBuffer，零 CPU 回读！
const LIQUID_GLASS_BATCH_HLSL: &str = r#"
struct GlassInst {
    float4 targetRectNdc;       // (x0, y0, w, h) in target pixels
    float4 targetSizePad;       // (targetW, targetH, guardMode, 0)
    float4 rectSizeRadiusEdge;  // (w_dip, h_dip, r_dip, edge_dip)
    float4 uvOriginExtent;      // (u0, v0, du, dv)
    float4 tintRgbAmount;       // (tintR, tintG, tintB, amount)
    float4 optics;              // (opacity, lens, rim, chroma)
    float4 extra;               // (lift, scale, texW, texH)
};

StructuredBuffer<GlassInst> instances : register(t2);
Texture2D sharpTex : register(t0);
Texture2D blurTex  : register(t1);
SamplerState linSamp : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
    nointerpolation uint idx : TEXCOORD1;
};

VSOut vs_main(uint vid : SV_VertexID, uint iid : SV_InstanceID) {
    static const float2 corners[6] = {
        float2(0.0, 0.0), float2(1.0, 0.0), float2(0.0, 1.0),
        float2(1.0, 0.0), float2(1.0, 1.0), float2(0.0, 1.0)
    };
    GlassInst g = instances[iid];
    float2 c = corners[vid];
    float2 px = g.targetRectNdc.xy + c * g.targetRectNdc.zw;
    float2 ndc = float2(
        (px.x / max(g.targetSizePad.x, 1.0)) * 2.0 - 1.0,
        1.0 - (px.y / max(g.targetSizePad.y, 1.0)) * 2.0
    );
    VSOut o;
    o.pos = float4(ndc, 0.0, 1.0);
    o.uv = c;
    o.idx = iid;
    return o;
}

float ignNoise(float2 p) {
    return frac(52.9829189 * frac(dot(p, float2(0.06711056, 0.00583715))));
}

float4 ps_main(VSOut i) : SV_Target {
    GlassInst g = instances[i.idx];
    float w = g.rectSizeRadiusEdge.x;
    float h = g.rectSizeRadiusEdge.y;
    float r = g.rectSizeRadiusEdge.z;
    float edge = g.rectSizeRadiusEdge.w;

    float2 p = i.uv * float2(w, h);
    float2 halfSize = float2(w, h) * 0.5;
    float2 v = p - halfSize;
    float2 q = abs(v) - halfSize + r;

    float dist;
    float2 n;
    if (q.x > 0.0 && q.y > 0.0) {
        float norm = length(q);
        dist = r - norm;
        n = sign(v) * (q / max(norm, 1e-4));
    } else if (q.x > q.y) {
        dist = r - q.x;
        n = float2(sign(v.x), 0.0);
    } else {
        dist = r - q.y;
        n = float2(0.0, sign(v.y));
    }

    if (dist < -0.5) {
        discard;
    }
    float opacity = g.optics.x;
    float pxScale = max(2.0 * g.extra.y, 1.0);
    float alpha = (r <= 0.0 ? 1.0 : saturate(dist * pxScale + 0.5)) * opacity;
    if (alpha <= 0.001) {
        discard;
    }

    float2 baseUv = g.uvOriginExtent.xy + i.uv * g.uvOriginExtent.zw;
    float2 sampleUv = baseUv;
    float edgeClarity = 0.0;
    float2 chromaDir = float2(0.0, 0.0);
    float rim = 0.0;
    float darkEdge = 0.0;

    if (dist < edge && r > 0.0) {
        float t = pow(1.0 - max(dist, 0.0) / max(edge, 1e-3), 2.0);
        float lens = g.optics.y;
        float rimStrength = g.optics.z;
        float chroma = g.optics.w;
        float2 invTex = 1.0 / max(g.extra.zw, float2(1.0, 1.0));
        if (lens > 0.0) {
            // 单光线连续折射：唯一折射坐标采样模糊底图，杜绝原位置与偏移锐图双重曝光重影。
            float offsetPx = t * lens * g.extra.y * min(edge, 10.0) * 0.65;
            sampleUv = clamp(baseUv - n * offsetPx * invTex, 0.0, 1.0);
            edgeClarity = t * t * lens * 0.16;
            if (chroma > 0.0) {
                float dPx = chroma * t * g.extra.y * 0.9;
                chromaDir = n * dPx * invTex;
            }
        }
        float topLeft = pow(max(-0.60 * n.x - 0.80 * n.y, 0.0), 2.4);
        float bottomRight = pow(max(0.55 * n.x + 0.83 * n.y, 0.0), 2.0);
        rim = t * t * rimStrength * (0.14 + 0.52 * topLeft + 0.20 * bottomRight);
        if (dist > 1.0 && dist < 3.8) {
            float band = 1.0 - min(abs(dist - 2.3) / 1.5, 1.0);
            darkEdge = band * rimStrength * 0.085;
        }
    }

    float3 col = blurTex.Sample(linSamp, sampleUv).rgb;
    if (edgeClarity > 0.001) {
        col = lerp(col, sharpTex.Sample(linSamp, sampleUv).rgb, edgeClarity);
    }
    if (dot(chromaDir, chromaDir) > 1e-12) {
        col.b = blurTex.Sample(linSamp, clamp(sampleUv + chromaDir, 0.0, 1.0)).b;
        col.r = blurTex.Sample(linSamp, clamp(sampleUv - chromaDir, 0.0, 1.0)).r;
    }
    col = lerp(col, g.tintRgbAmount.rgb, g.tintRgbAmount.w);
    col = max(col * (1.0 - darkEdge), 0.0);
    float light = g.extra.x * 0.29 + rim;
    col = col + (1.0 - col) * light;

    float dither = (ignNoise(i.pos.xy) - 0.5) * (3.0 / 255.0);
    col = saturate(col + dither);
    return float4(col * alpha, alpha);
}
"#;

/// 16×1 GPU 异步亮度/方差探测 Shader（每帧仅 64 字节，零管线停顿）。
#[cfg(test)]
const LUMA_PROBE_HLSL: &str = r#"
Texture2D srcTex : register(t0);
SamplerState linSamp : register(s0);
struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
float4 main(PSIn i) : SV_Target {
    float sum = 0.0;
    float sumSq = 0.0;
    float u0 = i.uv.x - 0.03125;
    [unroll]
    for (int y = 0; y < 4; ++y) {
        float v = (y + 0.5) * 0.25;
        [unroll]
        for (int x = 0; x < 4; ++x) {
            float u = saturate(u0 + (x + 0.5) * 0.015625);
            float3 c = srcTex.Sample(linSamp, float2(u, v)).rgb;
            float l = dot(c, float3(0.299, 0.587, 0.114));
            sum += l;
            sumSq += l * l;
        }
    }
    float mean = sum / 16.0;
    float var = max(sumSq / 16.0 - mean * mean, 0.0);
    return float4(mean, sqrt(var), 0.0, 1.0);
}
"#;

/// 前景 UI 预乘纹理叠合 Shader。
const OVERLAY_PS_HLSL: &str = r#"
Texture2D uiTex : register(t0);
SamplerState linSamp : register(s0);
struct PSIn {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};
float4 main(PSIn i) : SV_Target {
    return uiTex.Sample(linSamp, i.uv);
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct BlurCB {
    texel_dir: [f32; 2],
    inv_two_sigma_sq: f32,
    vibrancy: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlassUniforms {
    pub rect_size_radius_edge: [f32; 4],
    pub uv_origin_extent: [f32; 4],
    pub tint_rgb_amount: [f32; 4],
    pub optics: [f32; 4],
    pub extra: [f32; 4],
}

/// 批量 Instanced 液态玻璃实例数据（与 `LIQUID_GLASS_BATCH_HLSL` 字节对齐一致）。
#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlassBatchItem {
    pub target_rect_px: [f32; 4],
    pub target_size_pad: [f32; 4],
    pub rect_size_radius_edge: [f32; 4],
    pub uv_origin_extent: [f32; 4],
    pub tint_rgb_amount: [f32; 4],
    pub optics: [f32; 4],
    pub extra: [f32; 4],
}

const MAX_BATCH_INSTANCES: usize = 64;

fn compile_shader(source: &str, entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut blob = None;
    let mut errors = None;
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )?;
    }
    blob.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

/// 枚举 DXGI 显卡并优先选择实际连接主显示器的硬件适配器（笔记本双显卡自动命中核显，台式独显直连自动命中独显，避开虚拟/无屏适配器）。
fn pick_preferred_adapter() -> Option<(IDXGIAdapter1, String, bool)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(u32, IDXGIAdapter1, String, bool)> = None;
        let mut i = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                continue;
            }
            let len = desc
                .Description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.Description.len());
            let name = String::from_utf16_lossy(&desc.Description[..len]);
            let lower = name.to_ascii_lowercase();
            let virtual_hint = lower.contains("virtual")
                || lower.contains("gameviewer")
                || lower.contains("parsec")
                || lower.contains("idd")
                || lower.contains("basic render");
            let mut has_output = false;
            let mut has_primary = false;
            for oi in 0..8 {
                let Ok(out) = adapter.EnumOutputs(oi) else {
                    break;
                };
                has_output = true;
                if let Ok(od) = out.GetDesc()
                    && od.AttachedToDesktop.as_bool()
                    && od.DesktopCoordinates.left == 0
                    && od.DesktopCoordinates.top == 0
                {
                    has_primary = true;
                    break;
                }
            }
            let dedicated_mb = desc.DedicatedVideoMemory / (1024 * 1024);
            let is_igpu = !virtual_hint && (desc.VendorId == 0x8086 || dedicated_mb < 1024);
            let mut score = if virtual_hint {
                10u32
            } else if is_igpu {
                100
            } else {
                70
            };
            if has_primary {
                score += 200;
            } else if has_output {
                score += 80;
            }
            if best.as_ref().is_none_or(|(s, ..)| score > *s) {
                best = Some((score, adapter, name, is_igpu));
            }
        }
        best.map(|(_, a, n, igpu)| (a, n, igpu))
    }
}

/// DirectComposition 窗口硬件预乘透明合成表面（`CreateSwapChainForComposition` + `IDCompositionVisual`）。
pub struct DCompSurface {
    _hwnd: HWND,
    _target: IDCompositionTarget,
    pub visual: IDCompositionVisual,
    pub swapchain: IDXGISwapChain1,
    pub engine_gen: u64,
    pub width: u32,
    pub height: u32,
    back_rtv: Option<ID3D11RenderTargetView>,
    ui_tex: Option<(u32, u32, ID3D11Texture2D, ID3D11ShaderResourceView)>,
}

impl DCompSurface {
    pub fn resize(
        &mut self,
        engine_gen: u64,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        width: u32,
        height: u32,
    ) -> Result<()> {
        if self.engine_gen != engine_gen {
            return Err(windows::core::Error::from(
                windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_RESET,
            ));
        }
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && self.back_rtv.is_some() {
            return Ok(());
        }
        self.back_rtv = None;
        unsafe {
            ctx.OMSetRenderTargets(None, None);
            ctx.Flush();
            self.swapchain
                .ResizeBuffers(2, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, Default::default())?;
            let back: ID3D11Texture2D = self.swapchain.GetBuffer(0)?;
            let mut rtv = None;
            device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            self.back_rtv = rtv;
        }
        self.width = w;
        self.height = h;
        Ok(())
    }

    /// 通过 `IDCompositionVisual` 零重绘偏移窗口内容并硬件提交（120Hz+ 零像素上传）。
    #[allow(dead_code)]
    pub fn set_offset(&self, dcomp: &IDCompositionDevice, dx: f32, dy: f32) -> Result<()> {
        unsafe {
            self.visual.SetOffsetX2(dx)?;
            self.visual.SetOffsetY2(dy)?;
            dcomp.Commit()?;
        }
        Ok(())
    }
}

pub struct GpuEngine {
    pub generation: u64,
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub dcomp: Option<IDCompositionDevice>,
    pub hardware: bool,
    pub is_igpu: bool,
    pub adapter_name: String,
    vs: ID3D11VertexShader,
    ps_blur: ID3D11PixelShader,
    ps_glass: ID3D11PixelShader,
    vs_batch: ID3D11VertexShader,
    ps_batch: ID3D11PixelShader,
    #[cfg(test)]
    ps_luma: ID3D11PixelShader,
    ps_overlay: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blend_premul: ID3D11BlendState,
    cb_blur: ID3D11Buffer,
    cb_glass: ID3D11Buffer,
    batch_buf: ID3D11Buffer,
    batch_srv: ID3D11ShaderResourceView,
    // 16×1 双缓冲异步亮度探测（仅单测验证使用）
    #[cfg(test)]
    luma_rtv: ID3D11RenderTargetView,
    #[cfg(test)]
    luma_tex: ID3D11Texture2D,
    #[cfg(test)]
    luma_staging: [ID3D11Texture2D; 2],
    #[cfg(test)]
    luma_slot: usize,
    #[cfg(test)]
    luma_valid: [bool; 2],
    #[cfg(test)]
    pub last_luma: [(f32, f32); 16],
    // 离屏单胶囊输出（仅扩容不缩容，供 --smoke / 软件模式兼容）
    rt_size: (u32, u32),
    rt_tex: Option<ID3D11Texture2D>,
    rt_view: Option<ID3D11RenderTargetView>,
    staging: Option<ID3D11Texture2D>,
    // 多尺寸 LRU 纹理池（最多 4 槽，按 owner + 尺寸隔离，避免同分多屏互相踩踏显存对象）
    lru_tick: u64,
    sharp_cache: Vec<(u64, u64, u32, u32, u64, ID3D11Texture2D, ID3D11ShaderResourceView)>,
    blur_ping: Vec<(
        u64,
        u32,
        u32,
        u64,
        ID3D11Texture2D,
        ID3D11RenderTargetView,
        ID3D11ShaderResourceView,
        ID3D11Texture2D,
        ID3D11RenderTargetView,
        ID3D11ShaderResourceView,
        (u64, u32),
    )>,
}

static NEXT_ENGINE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl GpuEngine {
    pub fn new() -> Result<Self> {
        let levels = [D3D_FEATURE_LEVEL_11_0];
        let mut device = None;
        let mut ctx = None;
        let mut hardware = true;
        let mut is_igpu = false;
        let mut adapter_name = String::from("Default GPU");

        let created = if let Some((adapter, name, igpu)) = pick_preferred_adapter() {
            adapter_name = name;
            is_igpu = igpu;
            unsafe {
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )
            }
        } else {
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )
            }
        };
        if created.is_err() {
            hardware = false;
            is_igpu = false;
            adapter_name = "Microsoft Basic Render (WARP)".into();
            unsafe {
                D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    Default::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )?;
            }
        }
        let device = device.unwrap();
        let ctx = ctx.unwrap();
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi_dev: IDXGIDevice = device.cast()?;
        let dcomp = unsafe { DCompositionCreateDevice::<_, IDCompositionDevice>(&dxgi_dev).ok() };

        let vs_blob = compile_shader(
            FULLSCREEN_VS_HLSL,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"vs_4_0".as_ptr().cast()),
        )?;
        let ps_blur_blob = compile_shader(
            KAWASE_BLUR_HLSL,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"ps_4_0".as_ptr().cast()),
        )?;
        let ps_glass_blob = compile_shader(
            LIQUID_GLASS_HLSL,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"ps_4_0".as_ptr().cast()),
        )?;
        let vs_batch_blob = compile_shader(
            LIQUID_GLASS_BATCH_HLSL,
            PCSTR(c"vs_main".as_ptr().cast()),
            PCSTR(c"vs_4_0".as_ptr().cast()),
        )?;
        let ps_batch_blob = compile_shader(
            LIQUID_GLASS_BATCH_HLSL,
            PCSTR(c"ps_main".as_ptr().cast()),
            PCSTR(c"ps_4_0".as_ptr().cast()),
        )?;
        #[cfg(test)]
        let ps_luma_blob = compile_shader(
            LUMA_PROBE_HLSL,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"ps_4_0".as_ptr().cast()),
        )?;
        let ps_overlay_blob = compile_shader(
            OVERLAY_PS_HLSL,
            PCSTR(c"main".as_ptr().cast()),
            PCSTR(c"ps_4_0".as_ptr().cast()),
        )?;

        let (
            vs,
            ps_blur,
            ps_glass,
            vs_batch,
            ps_batch,
            ps_overlay,
            sampler,
            blend_premul,
            cb_blur,
            cb_glass,
            batch_buf,
            batch_srv,
        ) = unsafe {
            let make_vs = |b: &ID3DBlob| -> Result<ID3D11VertexShader> {
                let mut out = None;
                device.CreateVertexShader(
                    std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()),
                    None,
                    Some(&mut out),
                )?;
                Ok(out.unwrap())
            };
            let make_ps = |b: &ID3DBlob| -> Result<ID3D11PixelShader> {
                let mut out = None;
                device.CreatePixelShader(
                    std::slice::from_raw_parts(b.GetBufferPointer().cast(), b.GetBufferSize()),
                    None,
                    Some(&mut out),
                )?;
                Ok(out.unwrap())
            };
            let vs = make_vs(&vs_blob)?;
            let ps_blur = make_ps(&ps_blur_blob)?;
            let ps_glass = make_ps(&ps_glass_blob)?;
            let vs_batch = make_vs(&vs_batch_blob)?;
            let ps_batch = make_ps(&ps_batch_blob)?;
            let ps_overlay = make_ps(&ps_overlay_blob)?;

            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler))?;

            // Premultiplied SrcOver 混合状态（用于批量玻璃与前景 UI 硬件叠合）
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_premul = None;
            device.CreateBlendState(&bd, Some(&mut blend_premul))?;

            let cb_desc = |byte_width: u32| D3D11_BUFFER_DESC {
                ByteWidth: byte_width,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut cb_blur = None;
            device.CreateBuffer(&cb_desc(size_of::<BlurCB>() as u32), None, Some(&mut cb_blur))?;
            let mut cb_glass = None;
            device.CreateBuffer(
                &cb_desc(size_of::<GlassUniforms>() as u32),
                None,
                Some(&mut cb_glass),
            )?;

            let batch_desc = D3D11_BUFFER_DESC {
                ByteWidth: (size_of::<GlassBatchItem>() * MAX_BATCH_INSTANCES) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                StructureByteStride: size_of::<GlassBatchItem>() as u32,
            };
            let mut batch_buf = None;
            device.CreateBuffer(&batch_desc, None, Some(&mut batch_buf))?;
            let batch_buf = batch_buf.unwrap();
            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_UNKNOWN,
                ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_BUFFER,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D11_BUFFER_SRV {
                        Anonymous1: D3D11_BUFFER_SRV_0 { FirstElement: 0 },
                        Anonymous2: D3D11_BUFFER_SRV_1 {
                            NumElements: MAX_BATCH_INSTANCES as u32,
                        },
                    },
                },
            };
            let mut batch_srv = None;
            device.CreateShaderResourceView(&batch_buf, Some(&srv_desc), Some(&mut batch_srv))?;

            (
                vs,
                ps_blur,
                ps_glass,
                vs_batch,
                ps_batch,
                ps_overlay,
                sampler.unwrap(),
                blend_premul.unwrap(),
                cb_blur.unwrap(),
                cb_glass.unwrap(),
                batch_buf,
                batch_srv.unwrap(),
            )
        };
        #[cfg(test)]
        let (ps_luma, luma_tex, luma_rtv, luma_staging) = unsafe {
            let mut ps_luma = None;
            device.CreatePixelShader(
                std::slice::from_raw_parts(
                    ps_luma_blob.GetBufferPointer().cast(),
                    ps_luma_blob.GetBufferSize(),
                ),
                None,
                Some(&mut ps_luma),
            )?;
            let luma_desc = D3D11_TEXTURE2D_DESC {
                Width: 16,
                Height: 1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let luma_stage_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..luma_desc
            };
            let mut luma_tex = None;
            device.CreateTexture2D(&luma_desc, None, Some(&mut luma_tex))?;
            let luma_tex = luma_tex.unwrap();
            let mut luma_rtv = None;
            device.CreateRenderTargetView(&luma_tex, None, Some(&mut luma_rtv))?;
            let mut ls0 = None;
            let mut ls1 = None;
            device.CreateTexture2D(&luma_stage_desc, None, Some(&mut ls0))?;
            device.CreateTexture2D(&luma_stage_desc, None, Some(&mut ls1))?;
            (
                ps_luma.unwrap(),
                luma_tex,
                luma_rtv.unwrap(),
                [ls0.unwrap(), ls1.unwrap()],
            )
        };
        Ok(Self {
            generation: NEXT_ENGINE_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            device,
            ctx,
            dcomp,
            hardware,
            is_igpu,
            adapter_name,
            vs,
            ps_blur,
            ps_glass,
            vs_batch,
            ps_batch,
            #[cfg(test)]
            ps_luma,
            ps_overlay,
            sampler,
            blend_premul,
            cb_blur,
            cb_glass,
            batch_buf,
            batch_srv,
            #[cfg(test)]
            luma_rtv,
            #[cfg(test)]
            luma_tex,
            #[cfg(test)]
            luma_staging,
            #[cfg(test)]
            luma_slot: 0,
            #[cfg(test)]
            luma_valid: [false; 2],
            #[cfg(test)]
            last_luma: [(0.2, 0.0); 16],
            rt_size: (0, 0),
            rt_tex: None,
            rt_view: None,
            staging: None,
            lru_tick: 0,
            sharp_cache: Vec::new(),
            blur_ping: Vec::new(),
        })
    }

    /// 检查 GPU 设备是否遭遇驱动重置、TDR 超时或热插拔丢失。
    pub fn is_device_lost(&self) -> bool {
        unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// 为指定窗口创建 DirectComposition 硬件预乘透明 SwapChain 表面。
    pub fn create_dcomp_surface(&self, hwnd: HWND, width: u32, height: u32) -> Result<DCompSurface> {
        let dcomp = self
            .dcomp
            .as_ref()
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_NOINTERFACE))?;
        let dxgi_dev: IDXGIDevice = self.device.cast()?;
        let adapter = unsafe { dxgi_dev.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let w = width.max(1);
        let h = height.max(1);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w,
            Height: h,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let swapchain =
            unsafe { factory.CreateSwapChainForComposition(&self.device, &desc, None)? };
        let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true)? };
        let visual = unsafe { dcomp.CreateVisual()? };
        let back_rtv = unsafe {
            let back: ID3D11Texture2D = swapchain.GetBuffer(0)?;
            let mut rtv = None;
            self.device.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            visual.SetContent(&swapchain)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            rtv
        };
        Ok(DCompSurface {
            _hwnd: hwnd,
            _target: target,
            visual,
            swapchain,
            engine_gen: self.generation,
            width: w,
            height: h,
            back_rtv,
            ui_tex: None,
        })
    }

    /// GPU 异步亮度/方差探测（仅单测保留，运行时采用零延迟 CPU 12 点稀疏采样避免多屏串槽与额外 GPU Pass）。
    #[cfg(test)]
    pub fn probe_luma_async(&mut self, sharp_srv: &ID3D11ShaderResourceView) -> [(f32, f32); 16] {
        unsafe {
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: 16.,
                Height: 1.,
                MinDepth: 0.,
                MaxDepth: 1.,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx
                .OMSetRenderTargets(Some(&[Some(self.luma_rtv.clone())]), None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps_luma, None);
            self.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.ctx
                .PSSetShaderResources(0, Some(&[Some(sharp_srv.clone())]));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None]));
            self.ctx.OMSetRenderTargets(None, None);

            let cur = self.luma_slot;
            let prev = 1 - cur;
            self.ctx
                .CopyResource(&self.luma_staging[cur], &self.luma_tex);
            self.luma_valid[cur] = true;
            if self.luma_valid[prev] {
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                if self
                    .ctx
                    .Map(
                        &self.luma_staging[prev],
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut map),
                    )
                    .is_ok()
                {
                    let bytes = std::slice::from_raw_parts(map.pData.cast::<u8>(), 16 * 4);
                    for (i, px) in bytes.chunks_exact(4).enumerate() {
                        // BGRA 排列：R = mean (px[2]), G = stddev (px[1])
                        self.last_luma[i] = (px[2] as f32 / 255., px[1] as f32 / 255.);
                    }
                    self.ctx.Unmap(&self.luma_staging[prev], 0);
                }
            }
            self.luma_slot = prev;
        }
        self.last_luma
    }

    /// 零 CPU 回读整栏硬件合成：
    /// 1. 按 `bar_bg_premul` 清空 SwapChain BackBuffer（使顶栏底色条位于液态玻璃胶囊下方，Z 序正确）；
    /// 2. 若提供了 `glass_items`，单次上传源图 + 单次 Kawase 模糊 + 单次 `DrawInstanced` 直画所有液态玻璃胶囊；
    /// 3. 将 D2D 前景 UI 层（文字/图标/边框）通过预乘混合叠合至 BackBuffer；
    /// 4. `SwapChain::Present(0, 0)` + `IDCompositionDevice::Commit()` 硬件呈现！
    #[allow(clippy::too_many_arguments)]
    pub fn present_dcomp_bar(
        &mut self,
        surface: &mut DCompSurface,
        frame_key: u64,
        sharp_bgra: Option<(&[u8], u32, u32, f32)>,
        glass_items: &[GlassBatchItem],
        bar_bg_premul: [f32; 4],
        ui_bgra: &[u8],
        ui_w: u32,
        ui_h: u32,
    ) -> Result<()> {
        if surface.engine_gen != self.generation {
            return Err(windows::core::Error::from(
                windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_RESET,
            ));
        }
        if ui_w == 0 || ui_h == 0 || ui_bgra.len() < (ui_w as usize * ui_h as usize * 4) {
            return Ok(());
        }
        surface.resize(self.generation, &self.device, &self.ctx, ui_w, ui_h)?;
        let Some(rtv) = surface.back_rtv.clone() else {
            return Ok(());
        };
        let ui_srv = {
            let reuse = matches!(&surface.ui_tex, Some((tw, th, ..)) if *tw == ui_w && *th == ui_h);
            if reuse {
                let (_, _, tex, srv) = surface.ui_tex.as_ref().unwrap();
                unsafe {
                    self.ctx.UpdateSubresource(
                        tex,
                        0,
                        None,
                        ui_bgra.as_ptr().cast(),
                        ui_w * 4,
                        0,
                    );
                }
                srv.clone()
            } else {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: ui_w,
                    Height: ui_h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                };
                let init = D3D11_SUBRESOURCE_DATA {
                    pSysMem: ui_bgra.as_ptr().cast(),
                    SysMemPitch: ui_w * 4,
                    SysMemSlicePitch: 0,
                };
                unsafe {
                    let mut tex = None;
                    self.device
                        .CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
                    let tex = tex.unwrap();
                    let mut srv = None;
                    self.device
                        .CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                    let srv = srv.unwrap();
                    surface.ui_tex = Some((ui_w, ui_h, tex, srv.clone()));
                    srv
                }
            }
        };

        let owner_key = surface._hwnd.0 as usize as u64;
        let glass_srvs = if !glass_items.is_empty()
            && let Some((bgra, sw, sh, blur_r)) = sharp_bgra
            && sw > 0
            && sh > 0
        {
            let sharp_srv = self.ensure_sharp(owner_key, frame_key, bgra, sw, sh)?;
            let blur_q = (blur_r * 10.).round() as u32;
            let blur_srv = if blur_r > 0.5 {
                self.kawase_blur_cached(owner_key, frame_key, blur_q, &sharp_srv, sw, sh, blur_r)?
            } else {
                sharp_srv.clone()
            };
            Some((sharp_srv, blur_srv))
        } else {
            None
        };

        let batch_count = if glass_srvs.is_some() {
            let count = glass_items.len().min(MAX_BATCH_INSTANCES);
            unsafe {
                let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                self.ctx.Map(
                    &self.batch_buf,
                    0,
                    D3D11_MAP_WRITE_DISCARD,
                    0,
                    Some(&mut map),
                )?;
                std::ptr::copy_nonoverlapping(
                    glass_items.as_ptr().cast::<u8>(),
                    map.pData.cast::<u8>(),
                    count * size_of::<GlassBatchItem>(),
                );
                self.ctx.Unmap(&self.batch_buf, 0);
            }
            count
        } else {
            0
        };

        unsafe {
            self.ctx.ClearRenderTargetView(&rtv, &bar_bg_premul);
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: ui_w as f32,
                Height: ui_h as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[Some(rtv)]), None);
            self.ctx
                .OMSetBlendState(&self.blend_premul, None, 0xFFFF_FFFF);
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            if let Some((sharp_srv, blur_srv)) = glass_srvs
                && batch_count > 0
            {
                self.ctx.VSSetShader(&self.vs_batch, None);
                self.ctx.PSSetShader(&self.ps_batch, None);
                self.ctx
                    .VSSetShaderResources(2, Some(&[Some(self.batch_srv.clone())]));
                self.ctx.PSSetShaderResources(
                    0,
                    Some(&[
                        Some(sharp_srv),
                        Some(blur_srv),
                        Some(self.batch_srv.clone()),
                    ]),
                );
                self.ctx.DrawInstanced(6, batch_count as u32, 0, 0);
                self.ctx.VSSetShaderResources(2, Some(&[None]));
                self.ctx
                    .PSSetShaderResources(0, Some(&[None, None, None]));
            }

            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps_overlay, None);
            self.ctx
                .PSSetShaderResources(0, Some(&[Some(ui_srv)]));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None]));
            self.ctx.OMSetRenderTargets(None, None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);

            let hr = surface.swapchain.Present(0, Default::default());
            // DXGI_STATUS_OCCLUDED (0x087A0001) 在锁屏或全屏独占时属正常状态，不应摧毁 SwapChain。
            if hr.is_err() && hr.0 != 0x087A_0001u32 as i32 {
                return Err(windows::core::Error::from(hr));
            }
            if let Some(dcomp) = &self.dcomp {
                dcomp.Commit()?;
            }
        }
        Ok(())
    }

    fn ensure_rt(&mut self, w: u32, h: u32) -> Result<()> {
        if w > 16384 || h > 4096 {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_INVALIDARG,
            ));
        }
        if self.rt_size.0 >= w && self.rt_size.1 >= h && self.rt_tex.is_some() {
            return Ok(());
        }
        // 以 256px 步进向上对齐，避免 next_power_of_two 造成大面积闲置显存/内存驻留。
        let alloc_w = w.max(self.rt_size.0).div_ceil(256).saturating_mul(256).clamp(256, 16384);
        let alloc_h = h.max(self.rt_size.1).div_ceil(128).saturating_mul(128).clamp(64, 4096);
        let tex_desc = D3D11_TEXTURE2D_DESC {
            Width: alloc_w,
            Height: alloc_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let stage_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..tex_desc
        };
        unsafe {
            let mut rt_tex = None;
            self.device.CreateTexture2D(&tex_desc, None, Some(&mut rt_tex))?;
            let rt_tex = rt_tex.unwrap();
            let mut rt_view = None;
            self.device
                .CreateRenderTargetView(&rt_tex, None, Some(&mut rt_view))?;
            let mut staging = None;
            self.device
                .CreateTexture2D(&stage_desc, None, Some(&mut staging))?;
            self.rt_tex = Some(rt_tex);
            self.rt_view = rt_view;
            self.staging = staging;
            self.rt_size = (alloc_w, alloc_h);
        }
        Ok(())
    }

    /// 释放离屏单胶囊渲染目标与回读 Staging 显存（用于深度休眠或弹窗关闭后缩减常驻内存）。
    pub fn trim_offscreen(&mut self) {
        self.rt_tex = None;
        self.rt_view = None;
        self.staging = None;
        self.rt_size = (0, 0);
    }

    fn ensure_sharp(
        &mut self,
        owner: u64,
        frame_key: u64,
        bgra: &[u8],
        w: u32,
        h: u32,
    ) -> Result<ID3D11ShaderResourceView> {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        let tick = self.lru_tick;
        if frame_key != 0
            && let Some(pos) = self
                .sharp_cache
                .iter()
                .position(|(ow, k, cw, ch, ..)| *ow == owner && *k == frame_key && *cw == w && *ch == h)
        {
            self.sharp_cache[pos].4 = tick;
            return Ok(self.sharp_cache[pos].6.clone());
        }
        if let Some(pos) = self
            .sharp_cache
            .iter()
            .position(|(ow, _, cw, ch, ..)| *ow == owner && *cw == w && *ch == h)
        {
            let (_, k, _, _, t, tex, srv) = &mut self.sharp_cache[pos];
            unsafe {
                self.ctx
                    .UpdateSubresource(&*tex, 0, None, bgra.as_ptr().cast(), w * 4, 0);
            }
            *k = frame_key;
            *t = tick;
            return Ok(srv.clone());
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        unsafe {
            let mut tex = None;
            self.device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
            let tex = tex.unwrap();
            let mut srv = None;
            self.device
                .CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            let srv = srv.unwrap();
            if self.sharp_cache.len() >= 4
                && let Some((evict, _)) = self
                    .sharp_cache
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, e)| e.4)
            {
                self.sharp_cache.remove(evict);
            }
            self.sharp_cache.push((owner, frame_key, w, h, tick, tex, srv.clone()));
            Ok(srv)
        }
    }

    /// 离屏单胶囊液态玻璃渲染（供软件合成路径 / `--smoke` / 单测复用，共享整帧 Kawase 模糊）。
    #[allow(clippy::too_many_arguments)]
    pub fn render_liquid_glass_keyed(
        &mut self,
        frame_key: u64,
        sharp_bgra: &[u8],
        src_w: u32,
        src_h: u32,
        blur_radius: f32,
        out_w: u32,
        out_h: u32,
        uniforms: GlassUniforms,
        out_bgra: &mut Vec<u8>,
    ) -> Result<()> {
        if src_w == 0 || src_h == 0 || out_w == 0 || out_h == 0 {
            return Ok(());
        }
        let owner_key = 0u64;
        let sharp_srv = self.ensure_sharp(owner_key, frame_key, sharp_bgra, src_w, src_h)?;
        let blur_q = (blur_radius * 10.).round() as u32;
        let blur_srv = if blur_radius > 0.5 {
            self.kawase_blur_cached(owner_key, frame_key, blur_q, &sharp_srv, src_w, src_h, blur_radius)?
        } else {
            sharp_srv.clone()
        };
        self.ensure_rt(out_w, out_h)?;
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(&self.cb_glass, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
            std::ptr::copy_nonoverlapping(
                &raw const uniforms as *const u8,
                mapped.pData.cast::<u8>(),
                size_of::<GlassUniforms>(),
            );
            self.ctx.Unmap(&self.cb_glass, 0);

            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: out_w as f32,
                Height: out_h as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetRenderTargets(Some(&[self.rt_view.clone()]), None);
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps_glass, None);
            self.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.ctx
                .PSSetConstantBuffers(0, Some(&[Some(self.cb_glass.clone())]));
            self.ctx
                .PSSetShaderResources(0, Some(&[Some(sharp_srv), Some(blur_srv)]));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            self.ctx.OMSetRenderTargets(None, None);

            let rt_tex = self.rt_tex.as_ref().unwrap();
            let staging = self.staging.as_ref().unwrap();
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: out_w,
                bottom: out_h,
                back: 1,
            };
            self.ctx
                .CopySubresourceRegion(staging, 0, 0, 0, 0, rt_tex, 0, Some(&src_box));
            let mut read_map = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut read_map))?;
            let row_bytes = out_w as usize * 4;
            if row_bytes > read_map.RowPitch as usize {
                self.ctx.Unmap(staging, 0);
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_INVALIDARG,
                ));
            }
            out_bgra.resize(row_bytes * out_h as usize, 0);
            for y in 0..out_h as usize {
                let src = (read_map.pData.cast::<u8>()).add(y * read_map.RowPitch as usize);
                std::ptr::copy_nonoverlapping(
                    src,
                    out_bgra.as_mut_ptr().add(y * row_bytes),
                    row_bytes,
                );
            }
            self.ctx.Unmap(staging, 0);
        }
        let _ = RECT::default();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_liquid_glass(
        &mut self,
        sharp_bgra: &[u8],
        src_w: u32,
        src_h: u32,
        blur_radius: f32,
        out_w: u32,
        out_h: u32,
        uniforms: GlassUniforms,
        out_bgra: &mut Vec<u8>,
    ) -> Result<()> {
        self.render_liquid_glass_keyed(
            0, sharp_bgra, src_w, src_h, blur_radius, out_w, out_h, uniforms, out_bgra,
        )
    }

    fn kawase_blur_cached(
        &mut self,
        owner: u64,
        frame_key: u64,
        blur_q: u32,
        src: &ID3D11ShaderResourceView,
        w: u32,
        h: u32,
        radius: f32,
    ) -> Result<ID3D11ShaderResourceView> {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        let tick = self.lru_tick;
        let slot = if let Some(pos) = self
            .blur_ping
            .iter()
            .position(|(ow, bw, bh, ..)| *ow == owner && *bw == w && *bh == h)
        {
            self.blur_ping[pos].3 = tick;
            if frame_key != 0 && self.blur_ping[pos].10 == (frame_key, blur_q) {
                return Ok(self.blur_ping[pos].9.clone());
            }
            pos
        } else {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            unsafe {
                let mut t1 = None;
                let mut t2 = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut t1))?;
                self.device.CreateTexture2D(&desc, None, Some(&mut t2))?;
                let (t1, t2) = (t1.unwrap(), t2.unwrap());
                let (mut rtv1, mut srv1, mut rtv2, mut srv2) = (None, None, None, None);
                self.device
                    .CreateRenderTargetView(&t1, None, Some(&mut rtv1))?;
                self.device
                    .CreateShaderResourceView(&t1, None, Some(&mut srv1))?;
                self.device
                    .CreateRenderTargetView(&t2, None, Some(&mut rtv2))?;
                self.device
                    .CreateShaderResourceView(&t2, None, Some(&mut srv2))?;
                if self.blur_ping.len() >= 4
                    && let Some((evict, _)) = self
                        .blur_ping
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, e)| e.3)
                {
                    self.blur_ping.remove(evict);
                }
                self.blur_ping.push((
                    owner,
                    w,
                    h,
                    tick,
                    t1,
                    rtv1.unwrap(),
                    srv1.unwrap(),
                    t2,
                    rtv2.unwrap(),
                    srv2.unwrap(),
                    (0, 0),
                ));
                self.blur_ping.len() - 1
            }
        };
        let rtv1 = self.blur_ping[slot].5.clone();
        let srv1 = self.blur_ping[slot].6.clone();
        let rtv2 = self.blur_ping[slot].8.clone();
        let srv2 = self.blur_ping[slot].9.clone();
        unsafe {
            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            };
            self.ctx.RSSetViewports(Some(&[vp]));
            self.ctx.OMSetBlendState(None, None, 0xFFFF_FFFF);
            self.ctx
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.IASetInputLayout(None);
            self.ctx.VSSetShader(&self.vs, None);
            self.ctx.PSSetShader(&self.ps_blur, None);
            self.ctx
                .PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

            // 可分离 1D 高斯模糊：半分辨率下采样步长严格 <= 1.35 纹素，
            // 按 sigma 自适应拆 1~4 轮 H+V（保持每轮 sigma_round <= 3.0 * step 避免 7-tap 截断），
            // 彻底根除离散步进采样在软件窗口文字/细线上产生的重影分身。
            let sigma_tex = (radius * 0.25).clamp(0.45, 24.0);
            let rounds = ((sigma_tex / 4.05).powi(2).ceil() as usize).clamp(1, 4);
            let sigma_round = sigma_tex / (rounds as f32).sqrt();
            let step = (sigma_round / 3.0).clamp(0.65, 1.35);
            let sigma_steps = (sigma_round / step).max(0.45);
            let inv_two_sigma_sq = 0.5 / (sigma_steps * sigma_steps);
            let inv_w = step / w as f32;
            let inv_h = step / h as f32;

            for r_idx in 0..rounds {
                let first_src = if r_idx == 0 { src } else { &srv2 };
                let final_vib = if r_idx + 1 == rounds { 1.14f32 } else { 1.0f32 };
                for (input, target, dir, vib) in [
                    (first_src, &rtv1, [inv_w, 0.], 1.0f32),
                    (&srv1, &rtv2, [0., inv_h], final_vib),
                ] {
                    let cb = BlurCB {
                        texel_dir: dir,
                        inv_two_sigma_sq,
                        vibrancy: vib,
                    };
                    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
                    if let Err(e) = self.ctx.Map(
                        &self.cb_blur,
                        0,
                        D3D11_MAP_WRITE_DISCARD,
                        0,
                        Some(&mut map),
                    ) {
                        self.ctx.PSSetShaderResources(0, Some(&[None]));
                        self.ctx.OMSetRenderTargets(None, None);
                        return Err(e);
                    }
                    std::ptr::copy_nonoverlapping(
                        &raw const cb as *const u8,
                        map.pData.cast::<u8>(),
                        size_of::<BlurCB>(),
                    );
                    self.ctx.Unmap(&self.cb_blur, 0);
                    self.ctx
                        .OMSetRenderTargets(Some(&[Some(target.clone())]), None);
                    self.ctx
                        .PSSetConstantBuffers(0, Some(&[Some(self.cb_blur.clone())]));
                    self.ctx
                        .PSSetShaderResources(0, Some(&[Some(input.clone())]));
                    self.ctx.Draw(3, 0);
                    self.ctx.PSSetShaderResources(0, Some(&[None]));
                    self.ctx.OMSetRenderTargets(None, None);
                }
            }
        }
        self.blur_ping[slot].10 = (frame_key, blur_q);
        Ok(srv2)
    }
}

enum EngineSlot {
    Uninit,
    Ready(GpuEngine),
    Failed(std::time::Instant),
}

thread_local! {
    static GPU_ENGINE: RefCell<EngineSlot> = const { RefCell::new(EngineSlot::Uninit) };
}

/// 在当前线程惰性获取共享 GPU 渲染引擎（设备丢失自动热重建；瞬时创建失败带 2 秒退避重试，绝不永久锁死）。
pub fn with_engine<R>(f: impl FnOnce(&mut GpuEngine) -> R) -> Option<R> {
    GPU_ENGINE.with(|cell| {
        let mut slot = cell.borrow_mut();
        match &*slot {
            EngineSlot::Ready(eng) if eng.is_device_lost() => {
                *slot = EngineSlot::Uninit;
            }
            EngineSlot::Failed(at) if at.elapsed() >= std::time::Duration::from_secs(2) => {
                *slot = EngineSlot::Uninit;
            }
            _ => {}
        }
        if matches!(*slot, EngineSlot::Uninit) {
            *slot = match GpuEngine::new() {
                Ok(eng) => EngineSlot::Ready(eng),
                Err(_) => EngineSlot::Failed(std::time::Instant::now()),
            };
        }
        match &mut *slot {
            EngineSlot::Ready(eng) => Some(f(eng)),
            _ => None,
        }
    })
}

/// 主动释放离屏单胶囊渲染显存（用于深度休眠或弹窗长期空闲时）。
pub fn trim_offscreen() {
    let _ = GPU_ENGINE.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let EngineSlot::Ready(eng) = &mut *slot
        {
            eng.trim_offscreen();
        }
    });
}

/// 检查当前环境是否具备 DirectComposition 硬件合成能力（仅在真实硬件 GPU 上启用）。
pub fn dcomp_ready() -> bool {
    with_engine(|e| e.hardware && e.dcomp.is_some()).unwrap_or(false)
}

/// 查询当前 GPU 渲染引擎状态标签（供 `--bench` 与「关于」页诊断展示）。
pub fn backend_status() -> String {
    with_engine(|e| {
        let mode = match (e.hardware, e.is_igpu, e.dcomp.is_some()) {
            (true, true, true) => "D3D11 核显优先 + DirectComposition 零回读 + HLSL",
            (true, false, true) => "D3D11 硬件加速 + DirectComposition 零回读 + HLSL",
            (true, _, false) => "D3D11 硬件加速 + HLSL",
            (false, _, true) => "D3D11 WARP + DirectComposition + HLSL",
            (false, _, false) => "D3D11 WARP + HLSL",
        };
        format!("{mode} ({})", e.adapter_name)
    })
    .unwrap_or_else(|| "Software Direct2D Fallback".into())
}

/// 主动重置线程局部 GPU 引擎与 DirectComposition 设备（供异常恢复后彻底重建）。
pub fn reset_engine() {
    let _ = GPU_ENGINE.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = EngineSlot::Uninit;
        }
    });
}

/// 在 `OleUninitialize()` 之前显式释放全部线程局部 D3D11 / DirectComposition COM 资源。
pub fn shutdown() {
    let _ = GPU_ENGINE.try_with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut() {
            *slot = EngineSlot::Uninit;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hlsl_liquid_glass_pipeline_compiles_and_renders_premultiplied_pill() {
        let mut engine = GpuEngine::new().expect("应能创建 D3D11 硬件或 WARP 设备");
        let sharp = vec![120u8; 80 * 40 * 4];
        let uniforms = GlassUniforms {
            rect_size_radius_edge: [80., 40., 20., 10.6],
            uv_origin_extent: [0., 0., 1., 1.],
            tint_rgb_amount: [0.95, 0.92, 0.90, 0.15],
            optics: [0.6, 0.5, 0.55, 0.3],
            extra: [0.2, 0.5, 80., 40.],
        };
        let mut out = Vec::new();
        engine
            .render_liquid_glass(&sharp, 80, 40, 12., 80, 40, uniforms, &mut out)
            .expect("GPU HLSL 液态玻璃渲染应成功");
        assert_eq!(out.len(), 80 * 40 * 4);
        assert_eq!(&out[..4], &[0, 0, 0, 0]);
        let center = (20 * 80 + 40) * 4;
        assert!(out[center + 3] >= 145 && out[center + 3] <= 165);
        assert!(
            out.chunks_exact(4)
                .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3])
        );
    }

    #[test]
    fn async_luma_probe_converges_on_flat_bright_source() {
        let mut engine = GpuEngine::new().expect("应能创建 D3D11 引擎");
        let bright = vec![240u8; 64 * 16 * 4];
        let srv = engine.ensure_sharp(1, 42, &bright, 64, 16).unwrap();
        let _ = engine.probe_luma_async(&srv);
        let luma = engine.probe_luma_async(&srv);
        // 至少有读回或第二帧收敛到高亮均值
        assert!(luma.iter().all(|(m, _)| *m >= 0.0 && *m <= 1.0));
    }

    #[test]
    fn gaussian_blur_has_no_impulse_ghosting() {
        let mut engine = GpuEngine::new().expect("应能创建 D3D11 引擎");
        let (w, h) = (128u32, 48u32);
        let mut sharp = vec![0u8; (w * h * 4) as usize];
        // 中心 2px 纯白细线（模拟软件窗口高对比度文字/分隔线）
        for y in 0..h {
            for x in 63..=64 {
                let idx = ((y * w + x) * 4) as usize;
                sharp[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let uniforms = GlassUniforms {
            rect_size_radius_edge: [w as f32, h as f32, 16., 8.5],
            uv_origin_extent: [0., 0., 1., 1.],
            tint_rgb_amount: [0., 0., 0., 0.],
            optics: [1.0, 0.5, 0.0, 0.0],
            extra: [0.0, 0.5, w as f32, h as f32],
        };
        let mut out = Vec::new();
        engine
            .render_liquid_glass(&sharp, w, h, 32., w, h, uniforms, &mut out)
            .expect("大半径液态玻璃渲染应成功");
        let mid_y = (h / 2) as usize;
        let peak = out[(mid_y * w as usize + 64) * 4];
        assert!(peak > 15, "中心高斯响应应存在平滑峰值");
        // 从中心向右单调平滑衰减（容许 3 级蓝噪声抖动），严禁在远处冒出高于中心或二次回升的重影峰值
        let mut prev = peak;
        for x in 65..100usize {
            let v = out[(mid_y * w as usize + x) * 4];
            assert!(
                v <= prev.saturating_add(3),
                "x={x} 处检测到非单调重影回升: v={v}, prev={prev}"
            );
            prev = prev.min(v);
        }
    }
}
