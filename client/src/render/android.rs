use super::{Backends, Display, PresentWindow};
use std::sync::Arc;
use wgpu::rwh::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, WindowHandle};
use winit::platform::android::activity::ndk::native_window::NativeWindow;

#[derive(Debug)]
struct Surface(NativeWindow);

impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        self.0.window_handle()
    }
}
impl HasDisplayHandle for Surface {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::android())
    }
}
impl PresentWindow for Surface {
    fn size(&self) -> [u32; 2] {
        [self.0.width().max(0) as u32, self.0.height().max(0) as u32]
    }
}

impl Display {
    /// Drop the display before returning from the activity's TerminateWindow event.
    pub async fn open_android(
        window: NativeWindow,
        atlas: &[u8],
        paths: &[Backends],
    ) -> Result<Self, String> {
        Self::open_surface(Arc::new(Surface(window)), atlas, paths).await
    }
}
