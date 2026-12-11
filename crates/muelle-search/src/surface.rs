//! The window's picture on the Windows compositor, which can round its corners
//! further than Windows rounds a window, with the blurred desktop behind.

use windows::Foundation::{IClosable, Size};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{
    CompositionDrawingSurface, CompositionRoundedRectangleGeometry, Compositor, ContainerVisual,
    SpriteVisual,
};
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::{
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateDevice, ID2D1DeviceContext, ID2D1RenderTarget,
};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Composition::{
    ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
};
use windows::core::{Interface, Result};
use windows_numerics::{Matrix3x2, Vector2};

pub struct Surface {
    target: DesktopWindowTarget,
    root: ContainerVisual,
    backdrop: SpriteVisual,
    content: SpriteVisual,
    outline: CompositionRoundedRectangleGeometry,
    drawing: CompositionDrawingSurface,
    size: (i32, i32),
    corner_radius: f32,
    backdrop_visible: bool,
}

impl Surface {
    /// Needs a dispatcher queue on this thread.
    pub fn new(window: HWND) -> Result<Self> {
        let compositor = Compositor::new()?;
        // SAFETY: D3D writes only to the output slot, and the devices are kept
        // alive by the graphics device made from them.
        let graphics = unsafe {
            let mut d3d = None;
            // Drawn in software, as the dock does, to hold less memory.
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = d3d.ok_or_else(windows::core::Error::empty)?.cast()?;
            let d2d = D2D1CreateDevice(&dxgi, None)?;
            compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&d2d)?
        };
        let drawing = graphics.CreateDrawingSurface(
            Size {
                Width: 1.0,
                Height: 1.0,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let root = compositor.CreateContainerVisual()?;
        let outline = compositor.CreateRoundedRectangleGeometry()?;
        root.SetClip(&compositor.CreateGeometricClipWithGeometry(&outline)?)?;
        let backdrop = compositor.CreateSpriteVisual()?;
        backdrop.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
        let content = compositor.CreateSpriteVisual()?;
        content.SetBrush(&compositor.CreateSurfaceBrushWithSurface(&drawing)?)?;
        root.Children()?.InsertAtTop(&backdrop)?;
        root.Children()?.InsertAtTop(&content)?;
        // SAFETY: `window` is our own and outlives this target.
        let target = unsafe {
            compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window, false)?
        };
        target.SetRoot(&root)?;
        Ok(Self {
            target,
            root,
            backdrop,
            content,
            outline,
            drawing,
            size: (1, 1),
            corner_radius: -1.0,
            backdrop_visible: true,
        })
    }

    /// Sizes the window's shape, then draws it with `paint`, which works in
    /// device independent pixels. `radius` is in those too. `backdrop` toggles
    /// the DWM host backdrop sprite independently of the D2D fill alpha so
    /// translucent themes never render a solid black host backdrop when DWM
    /// disables blur.
    pub fn draw(
        &mut self,
        (width, height): (i32, i32),
        scale: f32,
        radius: f32,
        backdrop: bool,
        paint: impl FnOnce(&ID2D1RenderTarget) -> Result<()>,
    ) -> Result<()> {
        if (width, height) != self.size {
            let size = Vector2::new(width as f32, height as f32);
            self.drawing.Resize(SizeInt32 {
                Width: width,
                Height: height,
            })?;
            self.root.SetSize(size)?;
            self.backdrop.SetSize(size)?;
            self.content.SetSize(size)?;
            self.outline.SetSize(size)?;
            self.size = (width, height);
        }
        if backdrop != self.backdrop_visible {
            self.backdrop.SetIsVisible(backdrop)?;
            self.backdrop_visible = backdrop;
        }
        let corner_radius = radius * scale;
        if (corner_radius - self.corner_radius).abs() > f32::EPSILON {
            self.outline
                .SetCornerRadius(Vector2::new(corner_radius, corner_radius))?;
            self.corner_radius = corner_radius;
        }

        let interop: ICompositionDrawingSurfaceInterop = self.drawing.cast()?;
        let mut offset = POINT::default();
        // SAFETY: BeginDraw and EndDraw are paired, and `offset` outlives the
        // call that writes it.
        unsafe {
            let context: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            let drawn = context.cast::<ID2D1RenderTarget>().and_then(|target| {
                target.SetDpi(96.0 * scale, 96.0 * scale);
                // The surface may be part of a larger one.
                target.SetTransform(&Matrix3x2::translation(
                    offset.x as f32 / scale,
                    offset.y as f32 / scale,
                ));
                // ClearType cannot blend onto a translucent background.
                target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                paint(&target)
            });
            let ended = interop.EndDraw();
            drawn.and(ended)
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // A window takes only one target, so this one must let go of it.
        if let Ok(closable) = self.target.cast::<IClosable>() {
            let _ = closable.Close();
        }
    }
}
