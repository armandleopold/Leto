//! From the pixels of the screen to brightness and colours, on the card.
//!
//! An encoder takes pictures as NV12: a plane of brightness, then one of
//! two colours for each square of four pixels. The card draws both planes
//! itself from the picture of the screen, with two small programs, at the
//! size the device asked for. A screen of another shape is fitted inside,
//! with black around it.
//!
//! Pictures of ten bits are laid out the same way, as P010: two bytes for
//! each number, whose ten highest bits count. A screen in HDR comes as
//! light itself, and is written as BT.2100 says: in the colours of BT.2020
//! and the steps of SMPTE ST 2084, which reach 10,000 candelas a square
//! metre.
//!
//! Sunshine converts the same way (`display_vram.cpp`, read for this and
//! not copied). A colour serves two pixels across, and is put where the
//! left one is, as H.264 and H.265 say unless told otherwise: it is taken
//! from that pixel and half of each of its neighbours.

use windows::{
    Win32::Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
        Direct3D11::{
            D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET, D3D11_BUFFER_DESC,
            D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ, D3D11_CULL_NONE, D3D11_FILL_SOLID,
            D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FLOAT32_MAX, D3D11_FORMAT_SUPPORT_RENDER_TARGET,
            D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC,
            D3D11_RENDER_TARGET_VIEW_DESC, D3D11_RENDER_TARGET_VIEW_DESC_0,
            D3D11_RTV_DIMENSION_TEXTURE2D, D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA,
            D3D11_TEX2D_RTV, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT, ID3D11Buffer, ID3D11Device,
            ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
            ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
        },
        Dxgi::Common::{
            DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8_UNORM,
            DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM,
            DXGI_SAMPLE_DESC,
        },
    },
    core::{BOOL, s},
};

use crate::{
    screen::{Colours, Depth, fitted},
    straight::{bytes, compile},
};

/// Places a triangle over the whole of what is drawn into, and more: its
/// corners come from their numbers, so there is nothing to give the card
/// for them. `place` goes from 0 to 1 across and down the part drawn into.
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

/// What both programs are told: a row of numbers for brightness and one
/// for each colour (see `Colours::rows`), then how far apart two pixels of
/// brightness are across the screen, and how bright the white of an
/// ordinary picture is among those of HDR, or 0 for one made of light.
///
/// `light` is what a pixel read from the screen stands for, which colours
/// are mixed as, and `written` how that is written: both change nothing of
/// an ordinary screen. `level` is a number as the picture keeps it.
///
/// `HDR` and `TEN` say which pictures are made, before these lines.
const NUMBERS: &str = r"
Texture2D<float4> screen : register(t0);
SamplerState between : register(s0);
cbuffer numbers : register(b0) {
    float4 bright;
    float4 towards_blue;
    float4 towards_red;
    float4 apart;
};
#if HDR
static const float3x3 to_2020 = {
    0.6274039, 0.3292830, 0.0433131,
    0.0690973, 0.9195404, 0.0113623,
    0.0163914, 0.0880133, 0.8955953
};
float3 light(float3 seen) {
    if (apart.y > 0.0) {
        float3 low = seen / 12.92;
        float3 high = pow(max(seen + 0.055, 0.0) / 1.055, 2.4);
        seen = apart.y * (seen <= 0.04045 ? low : high);
    }
    // 1 is 80 candelas, counted here from 0 to 10,000.
    return saturate(mul(to_2020, seen) * (80.0 / 10000.0));
}
float3 written(float3 shown) {
    float3 grown = pow(max(shown, 0.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * grown) / (1.0 + 18.6875 * grown), 78.84375);
}
#else
float3 light(float3 seen) { return seen; }
float3 written(float3 shown) { return shown; }
#endif
#if TEN
float level(float value) {
    return floor(saturate(value) * 1023.0 + 0.5) * (64.0 / 65535.0);
}
#else
float level(float value) { return value; }
#endif
";

/// The brightness of each pixel.
const BRIGHTNESS: &str = r"
float main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float3 pixel = written(light(screen.Sample(between, place).rgb));
    return level(dot(pixel, bright.rgb) + bright.a);
}
";

/// The two colours of each square of four pixels. Read at its middle, the
/// screen gives the mean of the two pixels on each side of it: with the
/// same one pixel to the left, the colour is that of the left pixel and
/// half of each of its neighbours.
const COLOUR: &str = r"
float2 main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float3 right = light(screen.Sample(between, place).rgb);
    float3 left = light(screen.Sample(between, place - float2(apart.x, 0.0)).rgb);
    float3 pixel = written((left + right) * 0.5);
    return float2(
        level(dot(pixel, towards_blue.rgb) + towards_blue.a),
        level(dot(pixel, towards_red.rgb) + towards_red.a)
    );
}
";

/// What the two programs below share. They make a picture twice as high,
/// with a colour for every pixel, laid out as `full.rs` says. `area` is
/// where the screen goes in the picture: its left and its top, then one
/// over its width and its height; `whole` is the size of the picture.
///
/// `pixel` is the screen at one pixel of the picture, black around the
/// screen. At the screen's own size it is one of the screen's pixels, with
/// nothing of its neighbours.
const FULL: &str = r"
cbuffer places : register(b1) {
    float4 area;
    float4 whole;
};
float3 pixel(int2 at) {
    float2 place = (float2(at) + 0.5 - area.xy) * area.zw;
    float3 seen = screen.SampleLevel(between, place, 0).rgb;
    bool inside = all(place > 0.0) && all(place < 1.0);
    return written(light(inside ? seen : float3(0.0, 0.0, 0.0)));
}
";

/// The brightness of each pixel, then, below, the colours of the odd
/// columns: the first on the left, the second on the right.
const FULL_BRIGHTNESS: &str = r"
float main(float4 at : SV_Position) : SV_Target {
    int2 here = int2(at.xy);
    int2 size = int2(whole.xy);
    if (here.y < size.y) {
        return level(dot(pixel(here), bright.rgb) + bright.a);
    }
    int across = size.x >> 1;
    bool second = here.x >= across;
    int column = second ? here.x - across : here.x;
    float3 seen = pixel(int2(column * 2 + 1, here.y - size.y));
    float4 row = second ? towards_red : towards_blue;
    return level(dot(seen, row.rgb) + row.a);
}
";

/// The two colours of the even columns: the even rows, then the odd ones.
const FULL_COLOUR: &str = r"
float2 main(float4 at : SV_Position) : SV_Target {
    int2 here = int2(at.xy);
    int down = int(whole.y) >> 1;
    int row = here.y < down ? here.y * 2 : (here.y - down) * 2 + 1;
    float3 seen = pixel(int2(here.x * 2, row));
    return float2(
        level(dot(seen, towards_blue.rgb) + towards_blue.a),
        level(dot(seen, towards_red.rgb) + towards_red.a)
    );
}
";

/// How bright the white of an ordinary picture is on a screen in HDR,
/// where 1 is 80 candelas a square metre: 200, which is what Windows shows
/// it at unless told otherwise. A program that fills a screen in HDR may
/// have Windows hand over such a picture.
const WHITE: f32 = 2.5;

/// What the programs are told, as the card keeps it: sixteen numbers.
type Numbers = [f32; 16];

/// What those that give every pixel its colour are told besides.
type Places = [f32; 8];

/// A picture of brightness and colours on the card, and how each of its
/// planes is drawn into.
pub struct Target {
    pub texture: ID3D11Texture2D,
    brightness: ID3D11RenderTargetView,
    colour: ID3D11RenderTargetView,
}

/// The kind of picture an encoder takes numbers of `depth` in.
pub const fn kept_as(depth: Depth) -> DXGI_FORMAT {
    match depth {
        Depth::Eight => DXGI_FORMAT_NV12,
        Depth::Ten | Depth::Hdr => DXGI_FORMAT_P010,
    }
}

/// What turns pictures of the screen into pictures for an encoder.
pub struct Converter {
    device: ID3D11Device,
    commands: ID3D11DeviceContext,
    corners: ID3D11VertexShader,
    brightness: ID3D11PixelShader,
    colour: ID3D11PixelShader,
    between: ID3D11SamplerState,
    plain: ID3D11RasterizerState,
    numbers: ID3D11Buffer,
    colours: Colours,
    depth: Depth,
    size: (u32, u32),
    /// Where the screen goes in a picture with a colour for every pixel,
    /// for its programs. `None` for ordinary pictures.
    places: Option<ID3D11Buffer>,
    /// The size of the screen the numbers were last written for, and
    /// whether it was made of light.
    told_for: Option<((u32, u32), bool)>,
    /// Where pictures are read back to memory, for an encoder that does
    /// not work on the card.
    read: Option<ID3D11Texture2D>,
}

impl Converter {
    /// A converter to pictures of `size`, which is even both ways, written
    /// as `colours` and `depth` say. With `full`, each pixel has its own colour, and
    /// the pictures made are twice as high.
    pub fn new(
        device: &ID3D11Device,
        size: (u32, u32),
        colours: Colours,
        depth: Depth,
        full: bool,
    ) -> windows::core::Result<Self> {
        // SAFETY: plain calls into the device and what it gives, with
        // descriptions made here in full.
        unsafe {
            // A card that cannot draw into such a picture has no way to an
            // encoder here.
            let can = device.CheckFormatSupport(kept_as(depth)).unwrap_or(0);
            if can & D3D11_FORMAT_SUPPORT_RENDER_TARGET.0 as u32 == 0 {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_NOTIMPL,
                    "the graphics card does not draw pictures of brightness and colours",
                ));
            }
            let commands = device.GetImmediateContext()?;
            let corners = compile(CORNERS, s!("vs_4_0"))?;
            let numbers = format!(
                "#define HDR {}\n#define TEN {}\n{NUMBERS}",
                u32::from(depth == Depth::Hdr),
                u32::from(depth != Depth::Eight)
            );
            let (brightness, colour) = if full {
                (
                    format!("{numbers}{FULL}{FULL_BRIGHTNESS}"),
                    format!("{numbers}{FULL}{FULL_COLOUR}"),
                )
            } else {
                (format!("{numbers}{BRIGHTNESS}"), format!("{numbers}{COLOUR}"))
            };
            let brightness = compile(&brightness, s!("ps_4_0"))?;
            let colour = compile(&colour, s!("ps_4_0"))?;
            let mut vertex = None;
            device.CreateVertexShader(bytes(&corners), None, Some(&mut vertex))?;
            let mut bright = None;
            device.CreatePixelShader(bytes(&brightness), None, Some(&mut bright))?;
            let mut coloured = None;
            device.CreatePixelShader(bytes(&colour), None, Some(&mut coloured))?;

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

            let buffer = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Numbers>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let first = [0f32; 16];
            let first =
                D3D11_SUBRESOURCE_DATA { pSysMem: first.as_ptr().cast(), ..Default::default() };
            let mut numbers = None;
            device.CreateBuffer(&buffer, Some(&first), Some(&mut numbers))?;
            let mut places = None;
            if full {
                let buffer = D3D11_BUFFER_DESC { ByteWidth: size_of::<Places>() as u32, ..buffer };
                device.CreateBuffer(&buffer, None, Some(&mut places))?;
            }

            let none = windows::core::Error::empty;
            Ok(Self {
                device: device.clone(),
                commands,
                corners: vertex.ok_or_else(none)?,
                brightness: bright.ok_or_else(none)?,
                colour: coloured.ok_or_else(none)?,
                between: between.ok_or_else(none)?,
                plain: plain.ok_or_else(none)?,
                numbers: numbers.ok_or_else(none)?,
                colours: if depth == Depth::Hdr { colours.hdr() } else { colours },
                depth,
                size,
                places,
                told_for: None,
                read: None,
            })
        }
    }

    /// The size of the pictures an encoder is given.
    pub fn made(&self) -> (u32, u32) {
        (self.size.0, if self.places.is_some() { self.size.1 * 2 } else { self.size.1 })
    }

    /// One more picture to draw into.
    pub fn target(&self) -> windows::core::Result<Target> {
        let (width, height) = self.made();
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: kept_as(self.depth),
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let none = windows::core::Error::empty;
        // SAFETY: plain calls into the device, with descriptions made here
        // in full.
        unsafe {
            let mut texture = None;
            self.device.CreateTexture2D(&wanted, None, Some(&mut texture))?;
            let texture = texture.ok_or_else(none)?;
            // One number of brightness a pixel, then two of colour for each
            // square of four: each plane is drawn into as a picture of its
            // own.
            let plane = |format: DXGI_FORMAT| {
                let drawn = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: format,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                    },
                };
                let mut view = None;
                self.device.CreateRenderTargetView(&texture, Some(&drawn), Some(&mut view))?;
                view.ok_or_else(none)
            };
            let (one, two) = match self.depth {
                Depth::Eight => (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM),
                Depth::Ten | Depth::Hdr => (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM),
            };
            let brightness = plane(one)?;
            let colour = plane(two)?;
            Ok(Target { texture, brightness, colour })
        }
    }

    /// Makes `target` black: what a stream starts with when the screen
    /// gives no picture of itself.
    pub fn blacken(&mut self, target: &Target) {
        let [black, grey] = self.nothing();
        if let Some(places) = &self.places {
            // The rows below the brightness are colours, and a plane is
            // cleared whole: the programs draw it instead, with a screen
            // that is nowhere in the picture.
            // SAFETY: as in `draw`, with nothing to read the screen from,
            // which the card reads as black.
            unsafe {
                let told = self.numbers_for(self.size.0, true);
                let nowhere = self.places_for((self.size.0, 0, 1, 1));
                let commands = &self.commands;
                commands.UpdateSubresource(&self.numbers, 0, None, told.as_ptr().cast(), 0, 0);
                commands.UpdateSubresource(places, 0, None, nowhere.as_ptr().cast(), 0, 0);
                self.told_for = None;
                self.draw_planes(None, target, (0, 0, self.size.0, self.size.1));
            }
            return;
        }
        // SAFETY: plain calls into the card's commands, with views the same
        // device made.
        unsafe {
            self.commands.ClearRenderTargetView(&target.brightness, &black);
            self.commands.ClearRenderTargetView(&target.colour, &grey);
        }
    }

    /// Draws the screen in `screen`, which is `shown` pixels across and
    /// down, into `target`. `light` says that its numbers grow as light
    /// does, as those of a screen in HDR.
    pub fn draw(
        &mut self,
        screen: &ID3D11ShaderResourceView,
        shown: (u32, u32),
        light: bool,
        target: &Target,
    ) -> windows::core::Result<()> {
        let (left, top, width, height) = fitted(shown, self.size);
        let whole = (left, top, width, height) == (0, 0, self.size.0, self.size.1);
        // SAFETY: plain calls into the card's commands, with what the same
        // device made. All that drawing needs is said each time: the
        // encoder shares these commands.
        unsafe {
            let commands = &self.commands;
            if self.told_for != Some((shown, light)) {
                let told = self.numbers_for(width, light);
                commands.UpdateSubresource(&self.numbers, 0, None, told.as_ptr().cast(), 0, 0);
                if let Some(places) = &self.places {
                    let told = self.places_for((left, top, width, height));
                    commands.UpdateSubresource(places, 0, None, told.as_ptr().cast(), 0, 0);
                }
                self.told_for = Some((shown, light));
            }
            if !whole && self.places.is_none() {
                // Black around the screen: no brightness, and no colour.
                let [black, grey] = self.nothing();
                commands.ClearRenderTargetView(&target.brightness, &black);
                commands.ClearRenderTargetView(&target.colour, &grey);
            }
            self.draw_planes(Some(screen), target, (left, top, width, height));
        }
        Ok(())
    }

    /// What each plane is cleared with where there is no screen: black, and
    /// no colour.
    fn nothing(&self) -> [[f32; 4]; 2] {
        // Ten bits are the highest of sixteen.
        let kept = if self.depth == Depth::Eight { 1.0 } else { 1023.0 * 64.0 / 65535.0 };
        let [bright, blue, red] = self.colours.rows(self.depth.bits()).map(|row| row[3] * kept);
        [[bright, 0.0, 0.0, 1.0], [blue, red, 0.0, 1.0]]
    }

    /// What the programs are told for a screen `width` pixels across in
    /// the picture, made of `light` or not.
    fn numbers_for(&self, width: u32, light: bool) -> Numbers {
        let rows = self.colours.rows(self.depth.bits());
        let mut told: Numbers = [0.0; 16];
        told[..4].copy_from_slice(&rows[0]);
        told[4..8].copy_from_slice(&rows[1]);
        told[8..12].copy_from_slice(&rows[2]);
        told[12] = 1.0 / width as f32;
        told[13] = if light { 0.0 } else { WHITE };
        told
    }

    /// What those of a colour for every pixel are told besides, for a
    /// screen at this left, top, width and height of the picture.
    fn places_for(&self, (left, top, width, height): (u32, u32, u32, u32)) -> Places {
        [
            left as f32,
            top as f32,
            1.0 / width as f32,
            1.0 / height as f32,
            self.size.0 as f32,
            self.size.1 as f32,
            0.0,
            0.0,
        ]
    }

    /// Draws both planes of `target` from `screen`, whose place in the
    /// picture is `(left, top, width, height)`.
    ///
    /// # Safety
    ///
    /// `screen` and `target` were made by the device of this converter.
    unsafe fn draw_planes(
        &self,
        screen: Option<&ID3D11ShaderResourceView>,
        target: &Target,
        (left, top, width, height): (u32, u32, u32, u32),
    ) {
        // With a colour for every pixel, the programs find the place of the
        // screen themselves, in a picture drawn whole.
        let (left, top, width, height) = match self.made() {
            (across, down) if self.places.is_some() => (0, 0, across, down),
            _ => (left, top, width, height),
        };
        // SAFETY: plain calls into the card's commands, as the caller
        // promises.
        unsafe {
            let commands = &self.commands;
            commands.RSSetState(&self.plain);
            commands.IASetInputLayout(None);
            commands.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            commands.VSSetShader(&self.corners, None);
            commands
                .PSSetConstantBuffers(0, Some(&[Some(self.numbers.clone()), self.places.clone()]));
            commands.PSSetSamplers(0, Some(&[Some(self.between.clone())]));
            commands.PSSetShaderResources(0, Some(&[screen.cloned()]));

            let part = |shrunk: u32| D3D11_VIEWPORT {
                TopLeftX: (left / shrunk) as f32,
                TopLeftY: (top / shrunk) as f32,
                Width: (width / shrunk) as f32,
                Height: (height / shrunk) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            commands.OMSetRenderTargets(Some(&[Some(target.brightness.clone())]), None);
            commands.RSSetViewports(Some(&[part(1)]));
            commands.PSSetShader(&self.brightness, None);
            commands.Draw(3, 0);

            commands.OMSetRenderTargets(Some(&[Some(target.colour.clone())]), None);
            commands.RSSetViewports(Some(&[part(2)]));
            commands.PSSetShader(&self.colour, None);
            commands.Draw(3, 0);

            // Neither the screen nor the picture is held on to: the screen
            // goes back to Windows, and the picture to the encoder.
            commands.PSSetShaderResources(0, Some(&[None]));
            commands.OMSetRenderTargets(None, None);
            // The card starts on it now, not when it has more to do.
            commands.Flush();
        }
    }

    /// Reads `target` back into `planes`: its rows of brightness, then its
    /// rows of colours, with nothing between them. This waits for the card.
    pub fn read(&mut self, target: &Target, planes: &mut Vec<u8>) -> windows::core::Result<()> {
        let made = self.made();
        let each = if self.depth == Depth::Eight { 1 } else { 2 };
        let (width, height) = (made.0 as usize * each, made.1 as usize);
        // SAFETY: the picture is copied to a texture memory reads, of the
        // same size and kind, and its rows are read while it is mapped,
        // none past what the card says a row and the picture hold.
        unsafe {
            if self.read.is_none() {
                let wanted = D3D11_TEXTURE2D_DESC {
                    Width: made.0,
                    Height: made.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: kept_as(self.depth),
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut read = None;
                self.device.CreateTexture2D(&wanted, None, Some(&mut read))?;
                self.read = read;
            }
            let Some(read) = &self.read else {
                return Err(windows::core::Error::empty());
            };
            self.commands.CopyResource(read, &target.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.commands.Map(read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            planes.clear();
            planes.reserve(width * height * 3 / 2);
            if pitch >= width && !mapped.pData.is_null() {
                let start = mapped.pData.cast::<u8>().cast_const();
                // The colours come right after the rows of brightness, half
                // as many, each as long.
                for row in 0..height + height / 2 {
                    let row = std::slice::from_raw_parts(start.add(row * pitch), width);
                    planes.extend_from_slice(row);
                }
            }
            self.commands.Unmap(read, 0);
        }
        if planes.len() == width * height * 3 / 2 {
            Ok(())
        } else {
            Err(windows::core::Error::empty())
        }
    }
}
