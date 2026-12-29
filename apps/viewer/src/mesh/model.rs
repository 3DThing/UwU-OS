//! CPU scenes move once from the loader to GTK. Render resources stay on GTK's GL context.
use libloading::Library;
use std::sync::OnceLock;
use std::{
    ffi::{CStr, CString, c_char, c_void},
    path::Path,
    ptr,
};

// Keep the library resident while any scene, render handle or loader can use it.
struct Api {
    _library: Library,
    mesh_load:
        unsafe extern "C" fn(path: *const c_char, error: *mut c_char, len: usize) -> *mut c_void,
    mesh_free: unsafe extern "C" fn(model: *mut c_void),
    mesh_triangles: unsafe extern "C" fn(model: *mut c_void) -> u64,
    mesh_textures: unsafe extern "C" fn(model: *mut c_void) -> u32,
    mesh_clip: unsafe extern "C" fn(model: *mut c_void, index: u32) -> *const c_char,
    mesh_upload:
        unsafe extern "C" fn(model: *mut c_void, error: *mut c_char, len: usize) -> *mut c_void,
    mesh_release: unsafe extern "C" fn(renderer: *mut c_void),
    mesh_draw: unsafe extern "C" fn(
        renderer: *mut c_void,
        model: *mut c_void,
        camera: &Camera,
        time: f64,
        bg: *const u8,
    ) -> bool,
}
fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| Api::open().map_err(|e| format!("Не удалось загрузить модуль 3D · {e}")))
        .as_ref()
        .map_err(Clone::clone)
}
impl Api {
    fn open() -> Result<Self, Box<dyn std::error::Error>> {
        let exe = std::env::current_exe()?;
        let installed = exe.with_file_name("libuwu-viewer-mesh.so");
        let path = match option_env!("VIEWER_BUILD_MODULE").map(Path::new) {
            Some(built)
                if built
                    .ancestors()
                    .find(|p| p.ends_with("build"))
                    .and_then(Path::parent)
                    .is_some_and(|profile| exe.starts_with(profile)) =>
            {
                built
            }
            _ => &installed,
        };
        // Only the matching private module next to Viewer or its Cargo build output.
        unsafe {
            let library = Library::new(path)?;
            Ok(Self {
                mesh_load: *library.get(b"mesh_load")?,
                mesh_free: *library.get(b"mesh_free")?,
                mesh_triangles: *library.get(b"mesh_triangles")?,
                mesh_textures: *library.get(b"mesh_textures")?,
                mesh_clip: *library.get(b"mesh_clip")?,
                mesh_upload: *library.get(b"mesh_upload")?,
                mesh_release: *library.get(b"mesh_release")?,
                mesh_draw: *library.get(b"mesh_draw")?,
                _library: library,
            })
        }
    }
}
#[repr(C)]
#[derive(Default)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub padding: f32,
    pub clip: u32,
}
impl Camera {
    pub fn fit(&mut self, zoom: f32) {
        self.zoom = zoom;
        self.x = 0.;
        self.y = 0.;
    }
    pub fn zoom_at(&mut self, x: f32, y: f32, z: f32) {
        let ratio = z / self.zoom;
        self.x = x + (self.x - x) * ratio;
        self.y = y + (self.y - y) * ratio;
        self.zoom = z;
    }
}
pub struct Model {
    api: &'static Api,
    raw: *mut c_void,
    pub clips: Vec<String>,
    pub triangles: u64,
    pub textures: u32,
}
// Unique ownership. No GTK or GL handles are stored in the native Model.
unsafe impl Send for Model {}
impl Drop for Model {
    fn drop(&mut self) {
        unsafe { (self.api.mesh_free)(self.raw) }
    }
}
impl Model {
    pub fn load(path: &Path) -> Result<Self, String> {
        let api = api()?;
        let path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        let mut error = [0; 512];
        unsafe {
            let raw = (api.mesh_load)(path.as_ptr(), error.as_mut_ptr(), error.len());
            if raw.is_null() {
                return Err(CStr::from_ptr(error.as_ptr())
                    .to_string_lossy()
                    .into_owned());
            }
            let mut clips = vec![];
            loop {
                let name = (api.mesh_clip)(raw, clips.len() as u32);
                if name.is_null() {
                    break;
                }
                clips.push(CStr::from_ptr(name).to_string_lossy().into_owned());
            }
            Ok(Self {
                api,
                raw,
                clips,
                triangles: (api.mesh_triangles)(raw),
                textures: (api.mesh_textures)(raw),
            })
        }
    }
}
#[derive(Default)]
pub struct Renderer(*mut c_void);
impl Renderer {
    // Only called with the owning GLArea current, including before unrealize.
    pub fn release(&mut self) {
        if !self.0.is_null() {
            let api = api().expect("uploaded renderer owns a loaded module");
            unsafe { (api.mesh_release)(std::mem::replace(&mut self.0, ptr::null_mut())) }
        }
    }
    pub fn draw(
        &mut self,
        model: &mut Model,
        camera: &Camera,
        time: f64,
        color: [u8; 3],
    ) -> Result<(), String> {
        unsafe {
            if self.0.is_null() {
                let mut error = [0; 512];
                self.0 = (model.api.mesh_upload)(model.raw, error.as_mut_ptr(), error.len());
                if self.0.is_null() {
                    return Err(CStr::from_ptr(error.as_ptr())
                        .to_string_lossy()
                        .into_owned());
                }
            }
            if !(model.api.mesh_draw)(self.0, model.raw, camera, time, color.as_ptr()) {
                return Err("Ошибка отрисовки модели".into());
            }
            Ok(())
        }
    }
}
