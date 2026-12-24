//! Pictures that go straight from the decoder to the screen.
//!
//! The decoder's pictures are Direct3D's. Drawn by the window's OpenGL they
//! cross from one to the other, and wait for the window's next drawing.
//! Here the card that decoded a picture draws it itself, at once, on a pane
//! of its own inside Leto's window, and shows it: no OpenGL, and nothing of
//! the window's own pace.
//!
//! It is done the way Moonlight does it on Windows (`d3d11va.cpp` of
//! moonlight-qt, read for this and not copied): the card copies the picture
//! out of the decoder's textures into one a small program reads, that
//! program turns brightness and colours into pixels as it draws them, and
//! the picture is shown without waiting for the screen. The numbers of the
//! program are those of `convert.rs` and of `card.rs`.
//!
//! What the window shows over the pictures is drawn here too, since the pane
//! hides the window: see `front.rs`.
//!
//! Only on Windows.

use std::{ffi::c_void, mem::offset_of, sync::Arc};

use windows::{
    Win32::{
        Foundation::{HWND, RECT},
        Graphics::{
            Direct3D::{
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D_SRV_DIMENSION_TEXTURE2D, Fxc::D3DCompile,
                ID3DBlob,
            },
            Direct3D11::{
                D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_FLAG, D3D11_BIND_INDEX_BUFFER,
                D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_VERTEX_BUFFER, D3D11_BLEND_DESC,
                D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BUFFER_DESC,
                D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_COMPARISON_NEVER, D3D11_CULL_NONE,
                D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX,
                D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA, D3D11_RASTERIZER_DESC,
                D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
                D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0,
                D3D11_SUBRESOURCE_DATA, D3D11_TEX2D_SRV, D3D11_TEXTURE_ADDRESS_CLAMP,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIEWPORT, ID3D11BlendState,
                ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout,
                ID3D11Multithread, ID3D11PixelShader, ID3D11RasterizerState,
                ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
                ID3D11Texture2D, ID3D11VertexShader,
            },
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_UNSPECIFIED, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT,
                    DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8_UNORM,
                    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM,
                    DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32G32_FLOAT, DXGI_SAMPLE_DESC,
                },
                DXGI_FEATURE_PRESENT_ALLOW_TEARING, DXGI_MWA_NO_ALT_ENTER,
                DXGI_MWA_NO_WINDOW_CHANGES, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING,
                DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
                DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_EFFECT_FLIP_DISCARD,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGIFactory2, IDXGIFactory5,
                IDXGISwapChain1, IDXGISwapChain3,
            },
        },
        Media::MediaFoundation::IMFSample,
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::{BOOL, Interface as _, PCSTR, s},
};

use crate::{
    front::{Corner, Glyphs, Overlay},
    kept::windows::texture_of,
};

/// Places a triangle over the whole of what is drawn into, and more: its
/// corners come from their numbers, so there is nothing to give the card
/// for them. `place` goes from 0 to 1 across and down the part that shows.
const CORNERS: &str = r"
struct Corner {
    float4 at : SV_Position;
    float2 place : TEXCOORD0;
};
Corner main(uint number : SV_VertexID) {
    Corner corner;
    corner.place = float2((number << 1) & 2, number & 2);
    corner.at = float4(corner.place.x * 2.0 - 1.0, 1.0 - corner.place.y * 2.0, 0.0, 1.0);
    return corner;
}
";

/// What both programs below are told, and how they make a pixel of what
/// they read.
///
/// BT.601 in limited range, with the numbers of `card.rs`: brightness goes
/// from 16 to 235, and each colour from 16 to 240 around 128. `deep` brings
/// numbers of ten bits to the same places: they are the highest of sixteen.
///
/// With `hdr`, the numbers are those of BT.2020, and what comes out is what
/// the screen takes in HDR, in the same steps: nothing is made brighter or
/// darker on the way.
const HEAD: &str = r"
Texture2D<float> luma : register(t0);
Texture2D<float2> chroma : register(t1);
SamplerState between : register(s0);
cbuffer sizes : register(b0) {
    float2 shown;
    float2 luma_ends;
    float2 chroma_ends;
    float2 colour_shift;
    float2 pixels;
    float deep;
    float hdr;
};
float4 pixel(float bright, float2 coloured) {
    float y = 1.1641 * (bright * deep - 16.0 / 255.0);
    float2 c = coloured * deep - 128.0 / 255.0;
    if (hdr > 0.0) {
        return float4(
            y + 1.6787 * c.y,
            y - 0.1873 * c.x - 0.6504 * c.y,
            y + 2.1418 * c.x,
            1.0
        );
    }
    return float4(
        y + 1.5977 * c.y,
        y - 0.3906 * c.x - 0.8125 * c.y,
        y + 2.0156 * c.x,
        1.0
    );
}
";

/// The decoder's textures are larger than the picture, so only `shown` of
/// them is read, and never past `luma_ends` and `chroma_ends`: beyond them
/// is padding. A colour serves two pixels across, and an encoder puts it
/// where the left one is, which a texture has half a pixel further left
/// than its middle: the colours are read `colour_shift` to the right.
const COLOURS: &str = r"
float4 main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float2 spot = place * shown;
    return pixel(
        luma.Sample(between, min(spot, luma_ends)),
        chroma.Sample(between, min(spot + colour_shift, chroma_ends))
    );
}
";

/// The same for a picture with a colour for every pixel, laid out in a
/// picture twice as high as `full.rs` says. `pixels` is its own size. Each
/// colour is read from where it was put, and is that of its pixel alone;
/// between pixels, on a window of another size, it goes from one to the
/// next as the brightness does.
const FULL_COLOURS: &str = r"
float2 colour_at(int2 at) {
    int2 size = int2(pixels);
    at = clamp(at, int2(0, 0), size - 1);
    int across = at.x >> 1;
    int down = (at.y >> 1) + (at.y & 1) * (size.y >> 1);
    float2 even = chroma.Load(int3(across, down, 0));
    float2 odd = float2(
        luma.Load(int3(across, size.y + at.y, 0)),
        luma.Load(int3((size.x >> 1) + across, size.y + at.y, 0))
    );
    return (at.x & 1) ? odd : even;
}
float4 main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float bright = luma.Sample(between, min(place * shown, luma_ends));
    float2 spot = place * pixels - 0.5;
    float2 corner = floor(spot);
    float2 part = spot - corner;
    int2 first = int2(corner);
    float2 above = lerp(colour_at(first), colour_at(first + int2(1, 0)), part.x);
    float2 below = lerp(colour_at(first + int2(0, 1)), colour_at(first + int2(1, 1)), part.x);
    return pixel(bright, lerp(above, below, part.y));
}
";

/// Places the corners of what goes over the pictures, given in pixels of the
/// pane, of which there are `pane` across and down. With HDR, `light` brings
/// white down from the brightest a screen can be to that of a page.
const OVER_CORNERS: &str = r"
cbuffer about : register(b0) {
    float2 pane;
    float light;
    float unused;
};
struct Corner {
    float4 at : SV_Position;
    float2 place : TEXCOORD0;
    float4 colour : COLOR0;
};
Corner main(float2 at : POSITION, float2 place : TEXCOORD0, float4 colour : COLOR0) {
    Corner corner;
    corner.at = float4(at.x / pane.x * 2.0 - 1.0, 1.0 - at.y / pane.y * 2.0, 0.0, 1.0);
    corner.place = place;
    corner.colour = float4(colour.rgb * light, colour.a);
    return corner;
}
";

/// Colours it as the window does: numbers multiplied as they are, which is
/// what makes letters look right.
const OVER_COLOURS: &str = r"
Texture2D glyphs : register(t0);
SamplerState between : register(s0);
float4 main(
    float4 at : SV_Position,
    float2 place : TEXCOORD0,
    float4 colour : COLOR0
) : SV_Target {
    return glyphs.Sample(between, place) * colour;
}
";

/// White of 203 candelas, that of a page beside pictures in HDR (BT.2408),
/// in the steps of HDR.
const WHITE_IN_HDR: f32 = 0.58;

/// What the programs are told about sizes: `shown`, `luma_ends`,
/// `chroma_ends`, `colour_shift` and `pixels`, two numbers each, then `deep`
/// and `hdr`.
type Sizes = [f32; 12];

/// What the programs are told for a picture of `shown` pixels in textures
/// laid out `laid` pixels across and down, as `drawn` says.
fn sizes(shown: (u32, u32), laid: (u32, u32), drawn: Drawn) -> Sizes {
    let (width, height) = (shown.0 as f32, shown.1 as f32);
    let (across, down) = (laid.0.max(1) as f32, laid.1.max(1) as f32);
    [
        width / across,
        height / down,
        // The middle of the last pixel of brightness, and of colour, which
        // is two pixels wide and high.
        (width - 0.5) / across,
        (height - 0.5) / down,
        (width - 1.0) / across,
        (height - 1.0) / down,
        0.5 / across,
        0.0,
        width,
        height,
        // The ten highest of sixteen bits, counted as eight are.
        if drawn == Drawn::Eight { 1.0 } else { 65_535.0 / (64.0 * 4.0 * 255.0) },
        if drawn == Drawn::Hdr { 1.0 } else { 0.0 },
    ]
}

/// What the pictures are made of, and what the window is told it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Drawn {
    /// Eight bits for each number.
    Eight,
    /// Ten, of an ordinary picture.
    Ten,
    /// Ten, in HDR.
    Hdr,
}

impl Drawn {
    /// Pictures laid out in `format`, which are in HDR or not. `None` for
    /// those the programs do not read.
    fn of(format: DXGI_FORMAT, hdr: bool) -> Option<Self> {
        match format {
            DXGI_FORMAT_NV12 => Some(Self::Eight),
            DXGI_FORMAT_P010 => Some(if hdr { Self::Hdr } else { Self::Ten }),
            _ => None,
        }
    }

    /// What the window is drawn in.
    const fn format(self) -> DXGI_FORMAT {
        match self {
            Self::Eight => DXGI_FORMAT_R8G8B8A8_UNORM,
            Self::Ten | Self::Hdr => DXGI_FORMAT_R10G10B10A2_UNORM,
        }
    }

    const fn space(self) -> DXGI_COLOR_SPACE_TYPE {
        match self {
            Self::Eight | Self::Ten => DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            Self::Hdr => DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        }
    }
}

/// Draws the decoder's pictures on a window and shows them.
pub struct Straight {
    commands: ID3D11DeviceContext,
    /// The card's commands taken for a whole drawing, where Windows has
    /// that: the decoder gives them commands of its own in between.
    turns: Option<ID3D11Multithread>,
    window: HWND,
    chain: IDXGISwapChain1,
    /// What the chain was made with, said again each time it changes size.
    flags: DXGI_SWAP_CHAIN_FLAG,
    /// How a picture is shown: without waiting, torn or not.
    present: DXGI_PRESENT,
    /// What is drawn into, and how large it is. `None` until it is made
    /// for the size the window has.
    target: Option<(ID3D11RenderTargetView, (u32, u32))>,
    /// What the window was last told it is given.
    drawn: Drawn,
    corners: ID3D11VertexShader,
    colours: ID3D11PixelShader,
    full_colours: ID3D11PixelShader,
    between: ID3D11SamplerState,
    plain: ID3D11RasterizerState,
    /// What a picture of the current size and layout goes through.
    made: Option<Made>,
    /// The last picture has a colour for every pixel. `None` before the
    /// first.
    full: Option<bool>,
    /// Draws what goes over the pictures.
    over: Over,
    /// The device all of it was made by.
    device: ID3D11Device,
}

/// What draws over the pictures.
struct Over {
    corners: ID3D11VertexShader,
    colours: ID3D11PixelShader,
    /// How the numbers of a [`Corner`] are laid out.
    layout: ID3D11InputLayout,
    /// What is drawn hides what is under it as far as it says.
    mixed: ID3D11BlendState,
    /// Nothing is drawn outside a rectangle.
    within: ID3D11RasterizerState,
    /// What was drawn last over a picture, and what that takes.
    drawn: Option<Arc<Overlay>>,
    given: Option<Given>,
    /// The letters on the card, and those they are.
    glyphs: Option<(Arc<Glyphs>, ID3D11ShaderResourceView)>,
}

/// An [`Overlay`] on the card.
struct Given {
    corners: ID3D11Buffer,
    triangles: ID3D11Buffer,
}

/// What is made once for pictures of one size, in textures of one layout.
struct Made {
    shown: (u32, u32),
    laid: (u32, u32, DXGI_FORMAT),
    drawn: Drawn,
    /// The latest picture, in the planes the decoder made.
    picture: ID3D11Texture2D,
    luma: ID3D11ShaderResourceView,
    chroma: ID3D11ShaderResourceView,
    sizes: ID3D11Buffer,
}

// SAFETY: the device was told to protect itself from several threads
// (`SetMultithreadProtected`), which covers what is made from it, and the
// window is only ever asked how large it is, which any thread may ask. A
// `Straight` is used by one thread at a time: its decoder's.
unsafe impl Send for Straight {}

impl Straight {
    /// What draws on `window` with `device`, the card the pictures are
    /// decoded on. With `torn`, a picture is shown at once even in the
    /// middle of a refresh of the screen, where Windows lets it.
    pub fn new(device: &ID3D11Device, window: isize, torn: bool) -> windows::core::Result<Self> {
        let window = HWND(window as *mut c_void);
        // SAFETY: plain calls into the device and what it gives, with
        // descriptions made here in full.
        unsafe {
            let commands = device.GetImmediateContext()?;
            let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let tears = torn && tearing(&factory);
            let flags =
                if tears { DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING } else { DXGI_SWAP_CHAIN_FLAG(0) };
            let (width, height) = inside(window).unwrap_or((16, 16));
            let wanted = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                Stereo: BOOL::from(false),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_STRETCH,
                // The newest picture replaces one not shown yet.
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_UNSPECIFIED,
                Flags: flags.0 as u32,
            };
            let chain = factory.CreateSwapChainForHwnd(device, window, &wanted, None, None)?;
            // Leto's window decides what Alt+Enter does, not this.
            let _ = factory
                .MakeWindowAssociation(window, DXGI_MWA_NO_WINDOW_CHANGES | DXGI_MWA_NO_ALT_ENTER);

            let corners = compile(CORNERS, s!("vs_4_0"))?;
            let colours = compile(&format!("{HEAD}{COLOURS}"), s!("ps_4_0"))?;
            let mut vertex = None;
            device.CreateVertexShader(bytes(&corners), None, Some(&mut vertex))?;
            let mut pixel = None;
            device.CreatePixelShader(bytes(&colours), None, Some(&mut pixel))?;
            let full_colours = compile(&format!("{HEAD}{FULL_COLOURS}"), s!("ps_4_0"))?;
            let mut full_pixel = None;
            device.CreatePixelShader(bytes(&full_colours), None, Some(&mut full_pixel))?;

            // Read between the pixels, and up to the edges.
            let sampler = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: D3D11_FLOAT32_MAX,
                ..Default::default()
            };
            let mut between = None;
            device.CreateSamplerState(&sampler, Some(&mut between))?;
            // Every triangle is drawn, whichever way round.
            let drawn = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: BOOL::from(true),
                ..Default::default()
            };
            let mut plain = None;
            device.CreateRasterizerState(&drawn, Some(&mut plain))?;

            let none = windows::core::Error::empty;
            Ok(Self {
                turns: commands.cast().ok(),
                commands,
                window,
                chain,
                flags,
                present: if tears { DXGI_PRESENT_ALLOW_TEARING } else { DXGI_PRESENT(0) },
                target: None,
                drawn: Drawn::Eight,
                corners: vertex.ok_or_else(none)?,
                colours: pixel.ok_or_else(none)?,
                full_colours: full_pixel.ok_or_else(none)?,
                between: between.ok_or_else(none)?,
                plain: plain.ok_or_else(none)?,
                made: None,
                full: None,
                over: Over::new(device)?,
                device: device.clone(),
            })
        }
    }

    /// Whether pictures are shown in the middle of a refresh of the screen.
    pub fn tears(&self) -> bool {
        self.present == DXGI_PRESENT_ALLOW_TEARING
    }

    /// Draws the picture in `sample`, of which `shown` pixels across and
    /// down are to be seen, over the whole of the window, and shows it. With
    /// `full`, the picture in it is twice as high and has a colour for every
    /// pixel. With `hdr`, one of ten bits is in HDR, and is shown so where
    /// the screen does: Windows brings it down for one that does not.
    /// `over` goes over it. Nothing is waited for.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        device: &ID3D11Device,
        sample: &IMFSample,
        shown: (usize, usize),
        full: bool,
        hdr: bool,
        over: Option<&Arc<Overlay>>,
    ) -> windows::core::Result<()> {
        let shown = (u32::try_from(shown.0).unwrap_or(0), u32::try_from(shown.1).unwrap_or(0));
        // SAFETY: reading the sample the decoder just gave.
        let (source, slice, laid) = unsafe { texture_of(sample) }?;
        let turns = self.turns.clone();
        let _turn = Turn::take(turns.as_ref());
        if self.draw(device, &source, slice, laid, shown, full, hdr, over)? {
            self.present()?;
        }
        Ok(())
    }

    /// Shows the last picture once more with `over` over it, unless that is
    /// what shows. `false` when there has been no picture to show.
    pub fn show_again(&mut self, over: Option<&Arc<Overlay>>) -> windows::core::Result<bool> {
        let Some(full) = self.full else { return Ok(false) };
        if self.over.drawn.as_ref().map(Arc::as_ptr) == over.map(Arc::as_ptr) {
            return Ok(true);
        }
        let turns = self.turns.clone();
        let _turn = Turn::take(turns.as_ref());
        let device = self.device.clone();
        if self.paint(&device, full, over)? {
            self.present()?;
        }
        Ok(true)
    }

    /// At once: the newest picture replaces one not shown yet.
    fn present(&self) -> windows::core::Result<()> {
        // SAFETY: a plain call into the chain, which has its picture.
        unsafe { self.chain.Present(0, self.present) }.ok()
    }

    /// Draws `shown` pixels of the picture in `slice` of `source`, textures
    /// laid out as `laid` says, over the whole of the window, without
    /// showing it yet. `false` when the window has nothing to draw on.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        device: &ID3D11Device,
        source: &ID3D11Texture2D,
        slice: u32,
        laid: (u32, u32, DXGI_FORMAT),
        shown: (u32, u32),
        full: bool,
        hdr: bool,
        over: Option<&Arc<Overlay>>,
    ) -> windows::core::Result<bool> {
        let Some(drawn) = Drawn::of(laid.2, hdr) else {
            // Colours of another kind: not drawn here.
            log::debug!("pictures in {:?} do not go straight to the screen", laid.2);
            return Err(windows::core::Error::empty());
        };
        let same = |made: &Made| (made.shown, made.laid, made.drawn) == (shown, laid, drawn);
        if !self.made.as_ref().is_some_and(same) {
            self.made = Some(make(device, shown, laid, drawn)?);
        }
        let Some(made) = &self.made else {
            return Err(windows::core::Error::empty());
        };
        // SAFETY: the whole of one texture of the decoder's into one made
        // as large, of the same kind, by the same device. The decoder has
        // its texture back at once.
        unsafe {
            self.commands.CopySubresourceRegion(&made.picture, 0, 0, 0, 0, source, slice, None);
        }
        self.full = Some(full);
        self.paint(device, full, over)
    }

    /// Draws the picture copied last over the whole of the window, and
    /// `over` over it, without showing it yet. `false` when the window has
    /// nothing to draw on.
    fn paint(
        &mut self,
        device: &ID3D11Device,
        full: bool,
        over: Option<&Arc<Overlay>>,
    ) -> windows::core::Result<bool> {
        let Some(made) = &self.made else {
            return Err(windows::core::Error::empty());
        };
        let drawn = made.drawn;

        // A window that is gone, or has no size, has nothing to draw on.
        let Some(size) = inside(self.window) else { return Ok(false) };
        if self.drawn != drawn || self.target.as_ref().is_none_or(|(_, made_for)| *made_for != size)
        {
            // SAFETY: nothing of the chain is held while it changes size:
            // what was drawn into is let go of first.
            unsafe {
                self.commands.OMSetRenderTargets(None, None);
                self.target = None;
                // The card lets go of it for good only once told to.
                self.commands.Flush();
                self.chain.ResizeBuffers(0, size.0, size.1, drawn.format(), self.flags)?;
                if self.drawn != drawn {
                    // Windows 10 and later, which HDR needs anyway.
                    self.chain.cast::<IDXGISwapChain3>()?.SetColorSpace1(drawn.space())?;
                    log::info!("the pictures are now drawn as {drawn:?}");
                    self.drawn = drawn;
                }
                let back: ID3D11Texture2D = self.chain.GetBuffer(0)?;
                let mut target = None;
                device.CreateRenderTargetView(&back, None, Some(&mut target))?;
                self.target = Some((target.ok_or_else(windows::core::Error::empty)?, size));
            }
        }
        let Some((target, _)) = &self.target else {
            return Err(windows::core::Error::empty());
        };
        let whole = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: size.0 as f32,
            Height: size.1 as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // SAFETY: plain calls into the card's commands, with what the same
        // device made. All that drawing needs is said each time: showing a
        // picture takes what is drawn into away, and the decoder shares
        // these commands.
        unsafe {
            let commands = &self.commands;
            commands.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            commands.RSSetViewports(Some(&[whole]));
            commands.RSSetState(&self.plain);
            commands.OMSetBlendState(None, None, u32::MAX);
            commands.IASetInputLayout(None);
            commands.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            commands.VSSetShader(&self.corners, None);
            commands.PSSetShader(if full { &self.full_colours } else { &self.colours }, None);
            commands.PSSetConstantBuffers(0, Some(&[Some(made.sizes.clone())]));
            commands.PSSetSamplers(0, Some(&[Some(self.between.clone())]));
            commands.PSSetShaderResources(
                0,
                Some(&[Some(made.luma.clone()), Some(made.chroma.clone())]),
            );
            commands.Draw(3, 0);
            // The next picture is copied into what was just read from.
            commands.PSSetShaderResources(0, Some(&[None, None]));
        }
        let light = if drawn == Drawn::Hdr { WHITE_IN_HDR } else { 1.0 };
        self.over.draw(device, &self.commands, &self.between, size, light, over)?;
        Ok(true)
    }
}

impl Over {
    fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
        let none = windows::core::Error::empty;
        let number = |name, format, at: usize| D3D11_INPUT_ELEMENT_DESC {
            SemanticName: name,
            SemanticIndex: 0,
            Format: format,
            InputSlot: 0,
            AlignedByteOffset: at as u32,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        };
        let numbers = [
            number(s!("POSITION"), DXGI_FORMAT_R32G32_FLOAT, offset_of!(Corner, at)),
            number(s!("TEXCOORD"), DXGI_FORMAT_R32G32_FLOAT, offset_of!(Corner, place)),
            number(s!("COLOR"), DXGI_FORMAT_R8G8B8A8_UNORM, offset_of!(Corner, colour)),
        ];
        let mut mixing = D3D11_BLEND_DESC::default();
        mixing.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: BOOL::from(true),
            // The colours are multiplied already.
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        let cut = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: BOOL::from(true),
            ScissorEnable: BOOL::from(true),
            ..Default::default()
        };
        // SAFETY: plain calls into the device, with programs and
        // descriptions made here in full.
        unsafe {
            let corners = compile(OVER_CORNERS, s!("vs_4_0"))?;
            let colours = compile(OVER_COLOURS, s!("ps_4_0"))?;
            let (mut vertex, mut pixel) = (None, None);
            device.CreateVertexShader(bytes(&corners), None, Some(&mut vertex))?;
            device.CreatePixelShader(bytes(&colours), None, Some(&mut pixel))?;
            let (mut layout, mut mixed, mut within) = (None, None, None);
            device.CreateInputLayout(&numbers, bytes(&corners), Some(&mut layout))?;
            device.CreateBlendState(&mixing, Some(&mut mixed))?;
            device.CreateRasterizerState(&cut, Some(&mut within))?;
            Ok(Self {
                corners: vertex.ok_or_else(none)?,
                colours: pixel.ok_or_else(none)?,
                layout: layout.ok_or_else(none)?,
                mixed: mixed.ok_or_else(none)?,
                within: within.ok_or_else(none)?,
                drawn: None,
                given: None,
                glyphs: None,
            })
        }
    }

    /// Draws `over` with `commands` over what was just drawn, `pane` pixels
    /// across and down. What it draws into is set already.
    fn draw(
        &mut self,
        device: &ID3D11Device,
        commands: &ID3D11DeviceContext,
        between: &ID3D11SamplerState,
        pane: (u32, u32),
        light: f32,
        over: Option<&Arc<Overlay>>,
    ) -> windows::core::Result<()> {
        if self.drawn.as_ref().map(Arc::as_ptr) != over.map(Arc::as_ptr) {
            self.drawn = None;
            self.given = match over {
                Some(over) => self.give(device, over)?,
                None => None,
            };
            self.drawn = over.cloned();
        }
        let (Some(over), Some(given), Some((_, glyphs))) = (over, &self.given, &self.glyphs) else {
            return Ok(());
        };
        let about = [pane.0 as f32, pane.1 as f32, light, 0.0];
        let about = buffer(device, &about, D3D11_BIND_CONSTANT_BUFFER)?;
        // SAFETY: plain calls into the card's commands, with what the same
        // device made. Every triangle's corners were checked to be there.
        unsafe {
            commands.IASetInputLayout(&self.layout);
            let (stride, start) = (size_of::<Corner>() as u32, 0);
            commands.IASetVertexBuffers(
                0,
                1,
                Some(&Some(given.corners.clone())),
                Some(&stride),
                Some(&start),
            );
            commands.IASetIndexBuffer(&given.triangles, DXGI_FORMAT_R32_UINT, 0);
            commands.VSSetShader(&self.corners, None);
            commands.VSSetConstantBuffers(0, Some(&[Some(about)]));
            commands.PSSetShader(&self.colours, None);
            commands.PSSetShaderResources(0, Some(&[Some(glyphs.clone())]));
            commands.PSSetSamplers(0, Some(&[Some(between.clone())]));
            commands.RSSetState(&self.within);
            commands.OMSetBlendState(&self.mixed, None, u32::MAX);
            let (mut first, mut base) = (0, 0);
            for mesh in &over.meshes {
                let [left, top, right, bottom] = mesh.within;
                commands.RSSetScissorRects(Some(&[RECT { left, top, right, bottom }]));
                let count = mesh.triangles.len() as u32;
                commands.DrawIndexed(count, first, base);
                first += count;
                base += mesh.corners.len() as i32;
            }
            commands.PSSetShaderResources(0, Some(&[None]));
            commands.OMSetBlendState(None, None, u32::MAX);
        }
        Ok(())
    }

    /// Puts `over` on the card. `None` when there is nothing in it to draw.
    fn give(
        &mut self,
        device: &ID3D11Device,
        over: &Overlay,
    ) -> windows::core::Result<Option<Given>> {
        let corners: Vec<Corner> =
            over.meshes.iter().flat_map(|mesh| mesh.corners.iter().copied()).collect();
        let triangles: Vec<u32> =
            over.meshes.iter().flat_map(|mesh| mesh.triangles.iter().copied()).collect();
        if corners.is_empty() || triangles.is_empty() {
            return Ok(None);
        }
        let there = |mesh: &crate::Mesh| {
            mesh.triangles.iter().all(|&corner| (corner as usize) < mesh.corners.len())
        };
        if !over.meshes.iter().all(there) {
            return Err(windows::core::Error::empty());
        }
        if !self.glyphs.as_ref().is_some_and(|(had, _)| Arc::ptr_eq(had, &over.glyphs)) {
            self.glyphs = Some((over.glyphs.clone(), glyphs(device, &over.glyphs)?));
        }
        Ok(Some(Given {
            corners: buffer(device, &corners, D3D11_BIND_VERTEX_BUFFER)?,
            triangles: buffer(device, &triangles, D3D11_BIND_INDEX_BUFFER)?,
        }))
    }
}

/// `numbers` on the card, for `bind`: plain numbers, as [`Corner`] is.
fn buffer<T: Copy>(
    device: &ID3D11Device,
    numbers: &[T],
    bind: D3D11_BIND_FLAG,
) -> windows::core::Result<ID3D11Buffer> {
    let wanted = D3D11_BUFFER_DESC {
        ByteWidth: u32::try_from(size_of_val(numbers))
            .map_err(|_| windows::core::Error::empty())?,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        ..Default::default()
    };
    let first = D3D11_SUBRESOURCE_DATA { pSysMem: numbers.as_ptr().cast(), ..Default::default() };
    let mut made = None;
    // SAFETY: a buffer as large as the numbers, which live until it has them.
    unsafe { device.CreateBuffer(&wanted, Some(&first), Some(&mut made)) }?;
    made.ok_or_else(windows::core::Error::empty)
}

/// The letters on the card.
fn glyphs(
    device: &ID3D11Device,
    glyphs: &Glyphs,
) -> windows::core::Result<ID3D11ShaderResourceView> {
    let none = windows::core::Error::empty;
    let [width, height] = glyphs.size;
    if width == 0 || height == 0 || glyphs.pixels.len() < width * height * 4 {
        return Err(none());
    }
    let wanted = D3D11_TEXTURE2D_DESC {
        Width: width as u32,
        Height: height as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let first = D3D11_SUBRESOURCE_DATA {
        pSysMem: glyphs.pixels.as_ptr().cast(),
        SysMemPitch: width as u32 * 4,
        SysMemSlicePitch: 0,
    };
    // SAFETY: a texture described in full, with bytes for all of its rows
    // that live until it has them.
    unsafe {
        let mut texture = None;
        device.CreateTexture2D(&wanted, Some(&first), Some(&mut texture))?;
        let mut view = None;
        device.CreateShaderResourceView(&texture.ok_or_else(none)?, None, Some(&mut view))?;
        view.ok_or_else(none)
    }
}

/// The card's commands, taken until this is dropped: nothing of another
/// thread's comes between those given meanwhile.
struct Turn<'a>(Option<&'a ID3D11Multithread>);

impl<'a> Turn<'a> {
    fn take(turns: Option<&'a ID3D11Multithread>) -> Self {
        if let Some(turns) = turns {
            // SAFETY: a plain call, answered by `Leave` when this drops.
            unsafe { turns.Enter() };
        }
        Self(turns)
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Some(turns) = self.0 {
            // SAFETY: a plain call, after the `Enter` this was made with.
            unsafe { turns.Leave() };
        }
    }
}

/// Whether Windows lets a picture be shown in the middle of a refresh.
///
/// # Safety
///
/// A plain call into the factory.
unsafe fn tearing(factory: &IDXGIFactory2) -> bool {
    let Ok(newer) = factory.cast::<IDXGIFactory5>() else { return false };
    let mut allowed = BOOL::from(false);
    // SAFETY: as the caller promises, with room for the one answer asked.
    let asked = unsafe {
        newer.CheckFeatureSupport(
            DXGI_FEATURE_PRESENT_ALLOW_TEARING,
            (&raw mut allowed).cast(),
            size_of::<BOOL>() as u32,
        )
    };
    asked.is_ok() && allowed.as_bool()
}

/// How many pixels the inside of `window` is across and down. `None` for a
/// window with no inside to draw on.
fn inside(window: HWND) -> Option<(u32, u32)> {
    let mut all = RECT::default();
    // SAFETY: asking Windows about a window, which any thread may do; a
    // window that is gone gives an error.
    unsafe { GetClientRect(window, &mut all) }.ok()?;
    let width = u32::try_from(all.right - all.left).ok()?;
    let height = u32::try_from(all.bottom - all.top).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

/// The program in `source`, made for the card by Windows' own compiler.
///
/// # Safety
///
/// `kind` names a kind of program the compiler knows.
pub(crate) unsafe fn compile(source: &str, kind: PCSTR) -> windows::core::Result<ID3DBlob> {
    let mut made = None;
    let mut said: Option<ID3DBlob> = None;
    // SAFETY: the source with its length, a function called `main` in it,
    // and room for what comes back.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            kind,
            0,
            0,
            &mut made,
            Some(&mut said),
        )
    };
    if let Err(error) = compiled {
        // What the compiler said goes with the error: it names the line.
        return Err(match said {
            // SAFETY: what the compiler said, as long as it says it is.
            Some(said) => windows::core::Error::new(
                error.code(),
                String::from_utf8_lossy(unsafe { bytes(&said) }).trim(),
            ),
            None => error,
        });
    }
    made.ok_or_else(windows::core::Error::empty)
}

/// What is in `blob`.
///
/// # Safety
///
/// The bytes are read while `blob` lives.
pub(crate) unsafe fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob says where its bytes are and how many.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

/// The texture pictures are copied into, as large as the decoder's and of
/// their kind, how the program reads its brightness and its colours, and
/// what it is told about sizes.
fn make(
    device: &ID3D11Device,
    shown: (u32, u32),
    laid: (u32, u32, DXGI_FORMAT),
    drawn: Drawn,
) -> windows::core::Result<Made> {
    let wanted = D3D11_TEXTURE2D_DESC {
        Width: laid.0,
        Height: laid.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: laid.2,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let told = sizes(shown, (laid.0, laid.1), drawn);
    let buffer = D3D11_BUFFER_DESC {
        ByteWidth: size_of::<Sizes>() as u32,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let first = D3D11_SUBRESOURCE_DATA { pSysMem: told.as_ptr().cast(), ..Default::default() };
    let none = windows::core::Error::empty;
    // SAFETY: plain calls into the device, with descriptions made here in
    // full, and numbers that live until the buffer has them.
    unsafe {
        let mut picture = None;
        device.CreateTexture2D(&wanted, None, Some(&mut picture))?;
        let picture = picture.ok_or_else(none)?;
        // One number of brightness a pixel, then two of colour for each
        // square of four: each plane is read as a texture of its own.
        let plane = |format| {
            let read = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
                },
            };
            let mut view = None;
            device.CreateShaderResourceView(&picture, Some(&read), Some(&mut view))?;
            view.ok_or_else(none)
        };
        let (one, two) = match drawn {
            Drawn::Eight => (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM),
            Drawn::Ten | Drawn::Hdr => (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM),
        };
        let luma = plane(one)?;
        let chroma = plane(two)?;
        let mut sizes = None;
        device.CreateBuffer(&buffer, Some(&first), Some(&mut sizes))?;
        Ok(Made { shown, laid, drawn, picture, luma, chroma, sizes: sizes.ok_or_else(none)? })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_WARP,
                Direct3D11::{
                    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG,
                    D3D11_FORMAT_SUPPORT_TEXTURE2D, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                    D3D11_SDK_VERSION, D3D11_USAGE_STAGING, D3D11CreateDevice,
                },
                Dxgi::IDXGIAdapter,
            },
            UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
                SetWindowPos, WINDOW_EX_STYLE, WS_CHILD, WS_POPUP,
            },
        },
        core::w,
    };

    use super::*;

    /// Windows' own card made of software, which every Windows has, and
    /// which makes pictures of brightness and colours as a real one does.
    fn software_card() -> ID3D11Device {
        let mut device = None;
        // SAFETY: a device asked of Windows with room for it, and a plain
        // question to it.
        unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .expect("Windows makes a card of software");
            let device = device.expect("the card of software");
            // A test that drew nothing would say nothing: it fails instead.
            let can = device.CheckFormatSupport(DXGI_FORMAT_NV12).unwrap_or(0);
            assert_ne!(
                can & D3D11_FORMAT_SUPPORT_TEXTURE2D.0 as u32,
                0,
                "the card of software makes no pictures of brightness and colours"
            );
            device
        }
    }

    /// A picture as a decoder lays it out, 64 by 64 of which 64 by 48 show:
    /// red on the left and blue on the right, with green in the padding
    /// underneath, in BT.601's limited range.
    fn picture(device: &ID3D11Device) -> ID3D11Texture2D {
        const RED: [u8; 3] = [81, 90, 240];
        const BLUE: [u8; 3] = [41, 240, 110];
        const GREEN: [u8; 3] = [145, 54, 34];
        let colour = |x: usize, y: usize| match (x < 32, y < 48) {
            (_, false) => GREEN,
            (true, true) => RED,
            (false, true) => BLUE,
        };
        let mut planes = Vec::with_capacity(64 * 96);
        for y in 0..64 {
            planes.extend((0..64).map(|x| colour(x, y)[0]));
        }
        for y in (0..64).step_by(2) {
            for x in (0..64).step_by(2) {
                planes.extend(&colour(x, y)[1..]);
            }
        }
        textured(device, 64, &planes)
    }

    /// `planes` on the card, 64 pixels across and `height` down.
    fn textured(device: &ID3D11Device, height: u32, planes: &[u8]) -> ID3D11Texture2D {
        texture_in(device, DXGI_FORMAT_NV12, height, 64, planes)
            .expect("a texture with a picture in it")
    }

    /// The same in `format`, with rows of `row` bytes.
    fn texture_in(
        device: &ID3D11Device,
        format: DXGI_FORMAT,
        height: u32,
        row: u32,
        planes: &[u8],
    ) -> windows::core::Result<ID3D11Texture2D> {
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let first = D3D11_SUBRESOURCE_DATA {
            pSysMem: planes.as_ptr().cast(),
            SysMemPitch: row,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        // SAFETY: a texture described in full, with bytes for both of its
        // planes that live until it has them.
        unsafe { device.CreateTexture2D(&wanted, Some(&first), Some(&mut texture)) }?;
        texture.ok_or_else(windows::core::Error::empty)
    }

    /// Stripes one pixel wide, red and blue, 64 by 64 with a colour for
    /// every pixel, in an ordinary picture twice as high.
    fn stripes(device: &ID3D11Device) -> ID3D11Texture2D {
        const RED: [u8; 3] = [81, 90, 240];
        const BLUE: [u8; 3] = [41, 240, 110];
        let plane = |part: usize| -> Vec<u8> {
            (0..64 * 64).map(|at| if at % 2 == 0 { RED[part] } else { BLUE[part] }).collect()
        };
        let [mut luma, mut blue, mut red] = [Vec::new(), Vec::new(), Vec::new()];
        assert!(crate::full::pack(
            (64, 64),
            [&plane(0), &plane(1), &plane(2)],
            [&mut luma, &mut blue, &mut red]
        ));
        luma.extend(blue.iter().zip(&red).flat_map(|(&blue, &red)| [blue, red]));
        textured(device, 128, &luma)
    }

    /// The pixel `at` of what `straight` drew last, before it is shown.
    fn pixel(device: &ID3D11Device, straight: &Straight, at: (u32, u32)) -> [u8; 3] {
        let [red, green, blue, _] = four_bytes(device, straight, at);
        [red, green, blue]
    }

    /// A picture of 64 by 64 in ten bits: the first of `numbers`, which are
    /// brightness and two colours, on the left, and the second on the right.
    /// `None` where the card of software has no such pictures.
    fn in_ten_bits(device: &ID3D11Device, numbers: [[f32; 3]; 2]) -> Option<ID3D11Texture2D> {
        let kept = numbers.map(|three| three.map(|number| (number.round() as u16) << 6));
        let half = |x: usize| kept[usize::from(x >= 32)];
        let mut planes: Vec<u16> = (0..64 * 64).map(|at| half(at % 64)[0]).collect();
        for _ in 0..32 {
            planes.extend((0..64).step_by(2).flat_map(|x| [half(x)[1], half(x)[2]]));
        }
        let bytes: Vec<u8> = planes.into_iter().flat_map(u16::to_le_bytes).collect();
        let made = texture_in(device, DXGI_FORMAT_P010, 64, 128, &bytes);
        if let Err(error) = &made {
            println!("the card of software has no pictures of ten bits: {}", error.message());
        }
        made.ok()
    }

    /// The four bytes of the pixel `at` of what `straight` drew last.
    fn four_bytes(device: &ID3D11Device, straight: &Straight, at: (u32, u32)) -> [u8; 4] {
        // SAFETY: what was drawn into is copied to a texture memory reads,
        // and one pixel inside it is read while it is mapped.
        unsafe {
            let back: ID3D11Texture2D = straight.chain.GetBuffer(0).expect("what was drawn into");
            let mut like = D3D11_TEXTURE2D_DESC::default();
            back.GetDesc(&mut like);
            assert!(at.0 < like.Width && at.1 < like.Height, "{at:?} in {like:?}");
            like.Usage = D3D11_USAGE_STAGING;
            like.BindFlags = 0;
            like.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            like.MiscFlags = 0;
            let mut read = None;
            device.CreateTexture2D(&like, None, Some(&mut read)).expect("a texture to read");
            let read = read.expect("the texture to read");
            straight.commands.CopyResource(&read, &back);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            straight
                .commands
                .Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("the pixels in memory");
            let row = mapped.pData.cast::<u8>().add(at.1 as usize * mapped.RowPitch as usize);
            let pixel = row.add(at.0 as usize * 4).cast::<[u8; 4]>().read_unaligned();
            straight.commands.Unmap(&read, 0);
            pixel
        }
    }

    fn close_to(pixel: [u8; 3], wanted: [u8; 3]) -> bool {
        pixel.iter().zip(wanted).all(|(got, wanted)| got.abs_diff(wanted) <= 6)
    }

    #[test]
    fn windows_makes_both_programs_for_the_card() {
        // SAFETY: the two kinds of program the compiler is asked for.
        unsafe {
            compile(CORNERS, s!("vs_4_0")).expect("the program that places the corners");
            compile(&format!("{HEAD}{COLOURS}"), s!("ps_4_0"))
                .expect("the program that makes the colours");
            compile(OVER_CORNERS, s!("vs_4_0")).expect("the program that places what goes over");
            compile(OVER_COLOURS, s!("ps_4_0")).expect("the program that colours it");
            compile(&format!("{HEAD}{FULL_COLOURS}"), s!("ps_4_0"))
                .expect("the one for a colour for every pixel");
            let wrong = compile("float4 main() : SV_Target { return nothing; }", s!("ps_4_0"))
                .expect_err("a program that means nothing");
            assert!(wrong.message().contains("nothing"), "{}", wrong.message());
        }
    }

    #[test]
    fn a_card_draws_a_picture_in_its_colours_on_a_pane_and_shows_it() {
        let device = software_card();
        // SAFETY: two windows of a kind Windows has, one inside the other
        // as a pane is, neither shown, both closed below.
        let (around, pane) = unsafe {
            let around = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                200,
                200,
                None,
                None,
                None,
                None,
            )
            .expect("a window");
            let pane = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_CHILD,
                0,
                0,
                64,
                64,
                Some(around),
                None,
                None,
                None,
            )
            .expect("a pane inside it");
            (around, pane)
        };
        let source = picture(&device);
        let laid = (64, 64, DXGI_FORMAT_NV12);
        let mut straight = Straight::new(&device, pane.0 as isize, true).expect("what draws");

        // The 48 rows that show are drawn over the 64 of the pane: red on
        // the left and blue on the right down to the last row, and nothing
        // of the green padding.
        assert!(
            straight
                .draw(&device, &source, 0, laid, (64, 48), false, false, None)
                .expect("a drawing")
        );
        for y in [0, 31, 63] {
            let (left, right) =
                (pixel(&device, &straight, (8, y)), pixel(&device, &straight, (56, y)));
            assert!(close_to(left, [255, 0, 0]), "row {y}, left: {left:?}");
            assert!(close_to(right, [0, 0, 255]), "row {y}, right: {right:?}");
        }
        // SAFETY: a plain call into the chain, which has its picture.
        unsafe { straight.chain.Present(0, straight.present) }.ok().expect("the picture shown");

        // One with a colour for every pixel, in stripes one pixel wide, in
        // a picture twice as high: each has its own, up to the edges.
        let striped = stripes(&device);
        let tall = (64, 128, DXGI_FORMAT_NV12);
        assert!(
            straight
                .draw(&device, &striped, 0, tall, (64, 64), true, false, None)
                .expect("a drawing")
        );
        for at in [(0, 0), (30, 31), (62, 63)] {
            let (even, odd) =
                (pixel(&device, &straight, at), pixel(&device, &straight, (at.0 + 1, at.1)));
            assert!(close_to(even, [255, 0, 0]), "{even:?} at {at:?}");
            assert!(close_to(odd, [0, 0, 255]), "{odd:?} beside {at:?}");
        }

        // Ten bits for each number, as an ordinary picture and in HDR: the
        // same numbers stand for other colours, and the pane is told so.
        let limited =
            |[y, u, v]: [f32; 3]| [64.0 + 876.0 * y, 512.0 + 896.0 * u, 512.0 + 896.0 * v];
        // Red in BT.601, and a grey of 58 hundredths of the way up.
        let numbers = [limited([0.299, -0.1687, 0.5]), limited([0.58, 0.0, 0.0])];
        if let Some(deep) = in_ten_bits(&device, numbers) {
            let laid = (64, 64, DXGI_FORMAT_P010);
            for (hdr, expected) in [
                (false, [[1023, 0, 0], [593, 593, 593]]),
                // The red of BT.601 read as colours of BT.2020.
                (true, [[1023, 42, 0], [593, 593, 593]]),
            ] {
                assert!(
                    straight
                        .draw(&device, &deep, 0, laid, (64, 64), false, hdr, None)
                        .expect("a drawing in ten bits")
                );
                assert_eq!(straight.drawn, if hdr { Drawn::Hdr } else { Drawn::Ten });
                for (at, expected) in [(8, expected[0]), (56, expected[1])] {
                    let four = four_bytes(&device, &straight, (at, 32));
                    let packed = u32::from_le_bytes(four);
                    let found = [0, 10, 20].map(|shift| (packed >> shift & 0x3FF) as i32);
                    let near = found.iter().zip(expected).all(|(a, b)| (a - b).abs() <= 6);
                    assert!(near, "{found:?} for {expected:?} at {at}, in HDR: {hdr}");
                }
                // SAFETY: a plain call into the chain, which has its picture.
                unsafe { straight.chain.Present(0, straight.present) }.ok().expect("shown");
            }
            // And back to an ordinary one.
            assert!(
                straight
                    .draw(
                        &device,
                        &source,
                        0,
                        (64, 64, DXGI_FORMAT_NV12),
                        (64, 48),
                        false,
                        false,
                        None
                    )
                    .expect("a drawing")
            );
            assert!(close_to(pixel(&device, &straight, (8, 8)), [255, 0, 0]));
        }

        // What goes over a picture lets it through as far as it says, only
        // where it is to be, and goes again without another picture.
        let corner =
            |x: f32, y: f32| Corner { at: [x, y], place: [0.5; 2], colour: [0, 128, 0, 128] };
        let over = Arc::new(Overlay {
            meshes: vec![crate::Mesh {
                within: [0, 0, 64, 16],
                corners: vec![
                    corner(0.0, 0.0),
                    corner(64.0, 0.0),
                    corner(0.0, 32.0),
                    corner(64.0, 32.0),
                ],
                triangles: vec![0, 1, 2, 2, 1, 3],
            }],
            glyphs: Arc::new(Glyphs { size: [1, 1], pixels: vec![255; 4] }),
        });
        for again in [false, true] {
            if again {
                assert!(straight.paint(&device, false, None).expect("a drawing"));
                assert!(close_to(pixel(&device, &straight, (8, 8)), [255, 0, 0]));
                assert!(straight.paint(&device, false, Some(&over)).expect("a drawing"));
            } else {
                assert!(
                    straight
                        .draw(&device, &source, 0, laid, (64, 48), false, false, Some(&over))
                        .expect("a drawing")
                );
            }
            let (under, beside) =
                (pixel(&device, &straight, (8, 8)), pixel(&device, &straight, (8, 24)));
            assert!(close_to(under, [127, 128, 0]), "{under:?}, again: {again}");
            assert!(close_to(beside, [255, 0, 0]), "{beside:?}, again: {again}");
            let right = pixel(&device, &straight, (56, 8));
            assert!(close_to(right, [0, 128, 127]), "{right:?}, again: {again}");
        }
        straight.present().expect("the picture shown");
        assert!(straight.show_again(None).expect("the picture shown without"));
        assert!(straight.show_again(Some(&over)).expect("the picture shown with it"));

        // The window says so through what it shares with the decoder, and
        // never waits for a picture being drawn.
        let front = crate::Front::default();
        assert_eq!(front.put(Some(&over)), crate::Put::Refused, "nothing shows pictures yet");
        let held = Arc::new(Mutex::new(straight));
        front.shown_by(&held);
        assert_eq!(front.put(None), crate::Put::Shown);
        assert_eq!(front.put(Some(&over)), crate::Put::Shown);
        let drawing = held.lock().expect("a picture being drawn");
        assert_eq!(front.put(None), crate::Put::Busy);
        assert!(front.over().is_none(), "the next picture is drawn without it");
        drop(drawing);
        let mut straight = Arc::try_unwrap(held)
            .ok()
            .and_then(|held| held.into_inner().ok())
            .expect("what draws, back");
        assert_eq!(front.put(None), crate::Put::Refused, "the decoder is gone");

        // A pane of another size is drawn on at that size.
        // SAFETY: the pane made above, made smaller.
        unsafe {
            SetWindowPos(pane, None, 0, 0, 32, 20, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE)
                .expect("a smaller pane");
        }
        assert!(
            straight
                .draw(&device, &source, 0, laid, (64, 48), false, false, None)
                .expect("a drawing")
        );
        assert_eq!(straight.target.as_ref().map(|(_, size)| *size), Some((32, 20)));
        assert!(close_to(pixel(&device, &straight, (4, 19)), [255, 0, 0]));
        assert!(close_to(pixel(&device, &straight, (28, 0)), [0, 0, 255]));
        // SAFETY: as above.
        unsafe { straight.chain.Present(0, straight.present) }.ok().expect("the picture shown");

        // Pictures of another layout than the card's programs read are
        // turned down, and a pane that is gone has nothing drawn on it.
        let other = (64, 64, DXGI_FORMAT_R8G8B8A8_UNORM);
        assert!(straight.draw(&device, &source, 0, other, (64, 48), false, false, None).is_err());
        // SAFETY: the two windows made above, closed once.
        unsafe {
            DestroyWindow(pane).expect("the pane closed");
            assert!(
                !straight
                    .draw(&device, &source, 0, laid, (64, 48), false, false, None)
                    .expect("no drawing")
            );
            DestroyWindow(around).expect("the window closed");
        }
    }

    #[test]
    fn the_program_reads_the_picture_and_none_of_the_padding_around_it() {
        // 1080 rows in a texture of 1088, as a decoder lays them out.
        let told = sizes((3840, 1080), (3840, 1088), Drawn::Eight);
        assert_eq!(told[0], 1.0);
        assert!((told[1] - 1080.0 / 1088.0).abs() < 1e-6);
        // The last row of brightness is read at its middle at most, and
        // the last of colour, two rows high, at its own.
        assert!((told[3] - 1079.5 / 1088.0).abs() < 1e-6);
        assert!((told[5] - 1079.0 / 1088.0).abs() < 1e-6);
        // Colours are read half a pixel to the right, as in `card.rs`.
        assert!((told[6] - 0.5 / 3840.0).abs() < 1e-9);
        assert_eq!(told[7], 0.0);
        assert_eq!(size_of::<Sizes>() % 16, 0, "the card takes sixteen bytes at a time");
    }
}
