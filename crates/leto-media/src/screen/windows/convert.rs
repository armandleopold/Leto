//! From the pixels of the screen to brightness and colours, on the card.
//!
//! An encoder takes pictures as NV12: a plane of brightness, then one of
//! two colours for each square of four pixels. The card draws both planes
//! itself from the picture of the screen, with two small programs, at the
//! size the device asked for. A screen of another shape is fitted inside,
//! with black around it.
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
            DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
            DXGI_SAMPLE_DESC,
        },
    },
    core::{BOOL, s},
};

use crate::{
    screen::{Colours, fitted},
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
/// brightness are across the screen.
const NUMBERS: &str = r"
Texture2D<float4> screen : register(t0);
SamplerState between : register(s0);
cbuffer numbers : register(b0) {
    float4 bright;
    float4 towards_blue;
    float4 towards_red;
    float4 apart;
};
";

/// The brightness of each pixel.
const BRIGHTNESS: &str = r"
float main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float3 pixel = screen.Sample(between, place).rgb;
    return dot(pixel, bright.rgb) + bright.a;
}
";

/// The two colours of each square of four pixels. Read at its middle, the
/// screen gives the mean of the two pixels on each side of it: with the
/// same one pixel to the left, the colour is that of the left pixel and
/// half of each of its neighbours.
const COLOUR: &str = r"
float2 main(float4 at : SV_Position, float2 place : TEXCOORD0) : SV_Target {
    float3 right = screen.Sample(between, place).rgb;
    float3 left = screen.Sample(between, place - float2(apart.x, 0.0)).rgb;
    float3 pixel = (left + right) * 0.5;
    return float2(
        dot(pixel, towards_blue.rgb) + towards_blue.a,
        dot(pixel, towards_red.rgb) + towards_red.a
    );
}
";

/// What the programs are told, as the card keeps it: sixteen numbers.
type Numbers = [f32; 16];

/// A picture of brightness and colours on the card, and how each of its
/// planes is drawn into.
pub struct Target {
    pub texture: ID3D11Texture2D,
    brightness: ID3D11RenderTargetView,
    colour: ID3D11RenderTargetView,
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
    size: (u32, u32),
    /// The size of the screen the numbers were last written for.
    told_for: Option<(u32, u32)>,
    /// Where pictures are read back to memory, for an encoder that does
    /// not work on the card.
    read: Option<ID3D11Texture2D>,
}

impl Converter {
    /// A converter to pictures of `size`, which is even both ways, written
    /// as `colours` says.
    pub fn new(
        device: &ID3D11Device,
        size: (u32, u32),
        colours: Colours,
    ) -> windows::core::Result<Self> {
        // SAFETY: plain calls into the device and what it gives, with
        // descriptions made here in full.
        unsafe {
            // A card that cannot draw into such a picture has no way to an
            // encoder here.
            let can = device.CheckFormatSupport(DXGI_FORMAT_NV12).unwrap_or(0);
            if can & D3D11_FORMAT_SUPPORT_RENDER_TARGET.0 as u32 == 0 {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_NOTIMPL,
                    "the graphics card does not draw pictures of brightness and colours",
                ));
            }
            let commands = device.GetImmediateContext()?;
            let corners = compile(CORNERS, s!("vs_4_0"))?;
            let brightness = compile(&format!("{NUMBERS}{BRIGHTNESS}"), s!("ps_4_0"))?;
            let colour = compile(&format!("{NUMBERS}{COLOUR}"), s!("ps_4_0"))?;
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
                colours,
                size,
                told_for: None,
                read: None,
            })
        }
    }

    /// One more picture to draw into.
    pub fn target(&self) -> windows::core::Result<Target> {
        let wanted = D3D11_TEXTURE2D_DESC {
            Width: self.size.0,
            Height: self.size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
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
            // One byte of brightness a pixel, then two of colour for each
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
            let brightness = plane(DXGI_FORMAT_R8_UNORM)?;
            let colour = plane(DXGI_FORMAT_R8G8_UNORM)?;
            Ok(Target { texture, brightness, colour })
        }
    }

    /// Makes `target` black: what a stream starts with when the screen
    /// gives no picture of itself.
    pub fn blacken(&mut self, target: &Target) {
        let rows = self.colours.rows();
        let black = [rows[0][3], 0.0, 0.0, 1.0];
        let grey = [rows[1][3], rows[2][3], 0.0, 1.0];
        // SAFETY: plain calls into the card's commands, with views the same
        // device made.
        unsafe {
            self.commands.ClearRenderTargetView(&target.brightness, &black);
            self.commands.ClearRenderTargetView(&target.colour, &grey);
        }
    }

    /// Draws the screen in `screen`, which is `shown` pixels across and
    /// down, into `target`.
    pub fn draw(
        &mut self,
        screen: &ID3D11ShaderResourceView,
        shown: (u32, u32),
        target: &Target,
    ) -> windows::core::Result<()> {
        let (left, top, width, height) = fitted(shown, self.size);
        let whole = (left, top, width, height) == (0, 0, self.size.0, self.size.1);
        let rows = self.colours.rows();
        // SAFETY: plain calls into the card's commands, with what the same
        // device made. All that drawing needs is said each time: the
        // encoder shares these commands.
        unsafe {
            let commands = &self.commands;
            if self.told_for != Some(shown) {
                let mut told: Numbers = [0.0; 16];
                told[..4].copy_from_slice(&rows[0]);
                told[4..8].copy_from_slice(&rows[1]);
                told[8..12].copy_from_slice(&rows[2]);
                told[12] = 1.0 / width as f32;
                commands.UpdateSubresource(&self.numbers, 0, None, told.as_ptr().cast(), 0, 0);
                self.told_for = Some(shown);
            }
            if !whole {
                // Black around the screen: no brightness, and no colour.
                let black = [rows[0][3], 0.0, 0.0, 1.0];
                let grey = [rows[1][3], rows[2][3], 0.0, 1.0];
                commands.ClearRenderTargetView(&target.brightness, &black);
                commands.ClearRenderTargetView(&target.colour, &grey);
            }
            commands.RSSetState(&self.plain);
            commands.IASetInputLayout(None);
            commands.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            commands.VSSetShader(&self.corners, None);
            commands.PSSetConstantBuffers(0, Some(&[Some(self.numbers.clone())]));
            commands.PSSetSamplers(0, Some(&[Some(self.between.clone())]));
            commands.PSSetShaderResources(0, Some(&[Some(screen.clone())]));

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
        Ok(())
    }

    /// Reads `target` back into `planes`: its rows of brightness, then its
    /// rows of colours, with nothing between them. This waits for the card.
    pub fn read(&mut self, target: &Target, planes: &mut Vec<u8>) -> windows::core::Result<()> {
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        // SAFETY: the picture is copied to a texture memory reads, of the
        // same size and kind, and its rows are read while it is mapped,
        // none past what the card says a row and the picture hold.
        unsafe {
            if self.read.is_none() {
                let wanted = D3D11_TEXTURE2D_DESC {
                    Width: self.size.0,
                    Height: self.size.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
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
