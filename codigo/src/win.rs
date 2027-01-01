//! Ventanas emergentes propias, diálogos de JavaScript y teclas de pantalla completa.
//! Los eventos de WebView2 solo apuntan la petición (con su aplazamiento); las ventanas
//! se crean después, desde el bucle de eventos, sin reentrar en WebView2.
use crate::{rules, Msg};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};
use tao::{
    dpi::{LogicalSize, PhysicalPosition},
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    platform::windows::{WindowBuilderExtWindows, WindowExtWindows},
    window::{Window, WindowBuilder, WindowId},
};
use webview2_com::{
    take_pwstr, AcceleratorKeyPressedEventHandler, DocumentTitleChangedEventHandler,
    Microsoft::Web::WebView2::Win32::*, NewWindowRequestedEventHandler,
    ScriptDialogOpeningEventHandler, WindowCloseRequestedEventHandler,
};
use windows_core::{Interface, BOOL, HSTRING, PWSTR};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

pub const BAR_ID: u32 = u32::MAX;
/// Las pestañas usan identificadores pequeños; las emergentes empiezan aquí.
const FIRST_POPUP: u32 = 1 << 30;
const MAX_POPUPS: usize = 8;

/// Aplica detalles nativos ligeros. Si DWM no admite un atributo, se ignora sin
/// afectar el arranque ni la compatibilidad con versiones anteriores de Windows.
pub fn style_native_window(window: &Window) {
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const std::ffi::c_void,
            size: u32,
        ) -> i32;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWCP_ROUND: i32 = 2;
    let dark = 1i32;
    let corners = DWMWCP_ROUND;
    unsafe {
        let hwnd = window.hwnd();
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of_val(&dark) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corners as *const _ as *const _,
            std::mem::size_of_val(&corners) as u32,
        );
    }
}

struct PopupRequest {
    opener: u32,
    url: String,
    size: Option<(u32, u32)>,
    args: ICoreWebView2NewWindowRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    env: ICoreWebView2Environment,
}
struct Dialog {
    view: u32,
    kind: i32,
    message: String,
    default: String,
    host: String,
    args: ICoreWebView2ScriptDialogOpeningEventArgs,
    deferral: ICoreWebView2Deferral,
}
enum Request {
    Popup(PopupRequest),
    Dialog(Dialog),
}
thread_local!(static QUEUE: RefCell<VecDeque<Request>> = const { RefCell::new(VecDeque::new()) });

fn push(request: Request, proxy: &EventLoopProxy<Msg>) {
    QUEUE.with(|q| q.borrow_mut().push_back(request));
    let _ = proxy.send_event(Msg::Native);
}

unsafe fn text(read: impl FnOnce(*mut PWSTR) -> windows_core::Result<()>) -> String {
    let mut value = PWSTR::null();
    if read(&mut value).is_err() {
        return String::new();
    }
    take_pwstr(value)
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "Esta página".into())
}

/// Conecta una vista (pestaña, emergente o la propia interfaz).
pub fn attach(view: &WebView, id: u32, proxy: EventLoopProxy<Msg>) -> windows_core::Result<()> {
    let core = view.webview();
    unsafe {
        let mut token = Default::default();
        // F11 y Escape, aunque el foco esté dentro de la página.
        if id < FIRST_POPUP || id == BAR_ID {
            let keys = proxy.clone();
            view.controller().add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                    let mut key = 0u32;
                    unsafe {
                        args.KeyEventKind(&mut kind)?;
                        args.VirtualKey(&mut key)?;
                    }
                    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                        return Ok(());
                    }
                    if key == 0x7A {
                        let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                        unsafe {
                            args.SetHandled(true)?;
                            args.PhysicalKeyStatus(&mut status)?;
                        }
                        if !status.WasKeyDown.as_bool() {
                            let _ = keys.send_event(Msg::F11);
                        }
                    } else if key == 0x1B && id != BAR_ID {
                        let _ = keys.send_event(Msg::Escape(id));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        core.Settings()?.SetAreDefaultScriptDialogsEnabled(false)?;
        let dialogs = proxy.clone();
        core.add_ScriptDialogOpening(
            &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                unsafe {
                    let mut kind = COREWEBVIEW2_SCRIPT_DIALOG_KIND::default();
                    args.Kind(&mut kind)?;
                    push(
                        Request::Dialog(Dialog {
                            view: id,
                            kind: kind.0,
                            message: text(|p| args.Message(p)),
                            default: text(|p| args.DefaultText(p)),
                            host: if id == BAR_ID {
                                "Fortune Browser".into()
                            } else {
                                host_of(&text(|p| args.Uri(p)))
                            },
                            deferral: args.GetDeferral()?,
                            args,
                        }),
                        &dialogs,
                    );
                }
                Ok(())
            })),
            &mut token,
        )?;

        if id == BAR_ID {
            return Ok(());
        }
        let popups = proxy.clone();
        core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
                let (Some(sender), Some(args)) = (sender, args) else {
                    return Ok(());
                };
                unsafe {
                    let url = text(|p| args.Uri(p));
                    let opener = text(|p| sender.Source(p));
                    let mut user = BOOL::default();
                    args.IsUserInitiated(&mut user)?;
                    let size = args.WindowFeatures().ok().and_then(|f| {
                        let (mut has, mut w, mut h) = (BOOL::default(), 0u32, 0u32);
                        f.HasSize(&mut has).ok()?;
                        if !has.as_bool() {
                            return None;
                        }
                        f.Width(&mut w).ok()?;
                        f.Height(&mut h).ok()?;
                        Some((w, h))
                    });
                    args.SetHandled(true)?;
                    if !rules::is_popup(&url, &opener, size.is_some(), user.as_bool()) {
                        if !url.is_empty() && url != "about:blank" {
                            let _ = popups.send_event(Msg::Open(url));
                        }
                        return Ok(());
                    }
                    // Mismo entorno que el abridor: mismo perfil, cookies, proxy y window.opener.
                    let env = sender.cast::<ICoreWebView2_2>()?.Environment()?;
                    push(
                        Request::Popup(PopupRequest {
                            opener: id,
                            url,
                            size,
                            deferral: args.GetDeferral()?,
                            env,
                            args,
                        }),
                        &popups,
                    );
                }
                Ok(())
            })),
            &mut token,
        )?;

        if id >= FIRST_POPUP {
            let closing = proxy.clone();
            core.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    let _ = closing.send_event(Msg::PopupClose(id));
                    Ok(())
                })),
                &mut token,
            )?;
            let changed = proxy.clone();
            core.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |_, _| {
                    let _ = changed.send_event(Msg::PopupChanged(id));
                    Ok(())
                })),
                &mut token,
            )?;
        }
    }
    Ok(())
}

struct Popup {
    id: u32,
    /// Pestaña de la que procede (también para las anidadas).
    root: u32,
    // El orden importa: la vista se libera antes que su ventana.
    view: WebView,
    window: Window,
}

#[derive(Default)]
pub struct Windows {
    popups: Vec<Popup>,
    count: u32,
    open: Option<Dialog>,
    waiting: VecDeque<Dialog>,
    recent: HashMap<u32, (Instant, u32)>,
}

impl Windows {
    pub fn pump(
        &mut self,
        target: &EventLoopWindowTarget<Msg>,
        main: &Window,
        proxy: &EventLoopProxy<Msg>,
    ) {
        while let Some(request) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
            match request {
                Request::Popup(r) => self.popup(r, target, main, proxy),
                Request::Dialog(d) => {
                    // Una página que encadena avisos no puede secuestrar el navegador.
                    let seen = self.recent.entry(d.view).or_insert((Instant::now(), 0));
                    if seen.0.elapsed() > Duration::from_secs(30) {
                        *seen = (Instant::now(), 0);
                    }
                    seen.1 += 1;
                    if seen.1 > 8 {
                        unsafe {
                            let _ = d.deferral.Complete();
                        }
                        continue;
                    }
                    self.waiting.push_back(d);
                }
            }
        }
        self.next_dialog(main, proxy);
    }

    fn popup(
        &mut self,
        r: PopupRequest,
        target: &EventLoopWindowTarget<Msg>,
        main: &Window,
        proxy: &EventLoopProxy<Msg>,
    ) {
        let created = (self.popups.len() < MAX_POPUPS)
            .then(|| {
                let (w, h) = r.size.unwrap_or((520, 660));
                let window = WindowBuilder::new()
                    .with_title(format!("{} · Fortune Browser", host_of(&r.url)))
                    .with_inner_size(LogicalSize::new(
                        w.clamp(360, 1280) as f64,
                        h.clamp(420, 900) as f64,
                    ))
                    // Propiedad (no hija) de la ventana principal: queda encima, se minimiza con ella.
                    .with_owner_window(main.hwnd())
                    .build(target)
                    .ok()?;
                style_native_window(&window);
                if let Ok(at) = main.outer_position() {
                    let (outer, inner) = (main.outer_size(), window.outer_size());
                    window.set_outer_position(PhysicalPosition::new(
                        at.x + (outer.width as i32 - inner.width as i32) / 2,
                        at.y + ((outer.height as i32 - inner.height as i32) / 2).max(0),
                    ));
                }
                // Sin URL: WebView2 exige entregar la vista antes de que navegue.
                let view = WebViewBuilder::new()
                    .with_environment(r.env.clone())
                    .build(&window)
                    .ok()?;
                self.count += 1;
                let id = FIRST_POPUP + self.count;
                let root = self
                    .popups
                    .iter()
                    .find(|p| p.id == r.opener)
                    .map_or(r.opener, |p| p.root);
                attach(&view, id, proxy.clone()).ok()?;
                Some(Popup {
                    id,
                    root,
                    view,
                    window,
                })
            })
            .flatten();
        unsafe {
            if let Some(popup) = created {
                if r.args.SetNewWindow(&popup.view.webview()).is_ok() {
                    popup.window.set_focus();
                    let _ = popup.view.focus();
                    self.popups.push(popup);
                }
            } else if !r.url.is_empty() && r.url != "about:blank" {
                let _ = proxy.send_event(Msg::Open(r.url));
            }
            let _ = r.deferral.Complete();
        }
    }

    pub fn close(&mut self, id: u32, main: &Window) {
        let before = self.popups.len();
        self.popups.retain(|p| p.id != id);
        if before != self.popups.len() {
            match self.popups.last() {
                Some(p) => p.window.set_focus(),
                None => main.set_focus(),
            }
        }
    }

    pub fn find(&self, window: WindowId) -> Option<u32> {
        self.popups
            .iter()
            .find(|p| p.window.id() == window)
            .map(|p| p.id)
    }
    pub fn focus(&self, id: u32) {
        if let Some(p) = self.popups.iter().find(|p| p.id == id) {
            let _ = p.view.focus();
        }
    }

    /// El título muestra siempre el dominio: las emergentes no tienen barra de direcciones.
    pub fn changed(&self, id: u32) {
        let Some(p) = self.popups.iter().find(|p| p.id == id) else {
            return;
        };
        let core = p.view.webview();
        let (title, url) = unsafe { (text(|v| core.DocumentTitle(v)), text(|v| core.Source(v))) };
        p.window
            .set_title(&format!("{} — {title} · Fortune Browser", host_of(&url)));
    }

    /// Cierra las emergentes de pestañas que ya no existen: no quedan huérfanas.
    pub fn retain_tabs(&mut self, alive: impl Fn(u32) -> bool) {
        self.popups.retain(|p| alive(p.root));
    }
    pub fn clear(&mut self) {
        self.popups.clear();
    }

    fn enable(&self, main: &Window, on: bool) {
        main.set_enable(on);
        for p in &self.popups {
            p.window.set_enable(on);
        }
    }

    fn owner<'a>(&'a self, view: u32, main: &'a Window) -> &'a Window {
        self.popups
            .iter()
            .find(|p| p.id == view)
            .map_or(main, |p| &p.window)
    }

    fn next_dialog(&mut self, main: &Window, proxy: &EventLoopProxy<Msg>) {
        if self.open.is_some() {
            return;
        }
        let Some(d) = self.waiting.pop_front() else {
            return;
        };
        let owner = self.owner(d.view, main).hwnd();
        self.enable(main, false);
        let (kind, message, default, host, proxy) = (
            d.kind,
            d.message.clone(),
            d.default.clone(),
            d.host.clone(),
            proxy.clone(),
        );
        self.open = Some(d);
        // En otro hilo: el del WebView2 no se bloquea ni abre bucles anidados.
        std::thread::spawn(move || {
            let (ok, value) = native::show(owner, kind, &host, &message, &default);
            let _ = proxy.send_event(Msg::DialogDone(ok, value));
        });
    }

    pub fn dialog_done(
        &mut self,
        ok: bool,
        value: String,
        main: &Window,
        proxy: &EventLoopProxy<Msg>,
    ) {
        let Some(d) = self.open.take() else { return };
        unsafe {
            if ok {
                if d.kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT.0 {
                    let _ = d.args.SetResultText(&HSTRING::from(value));
                }
                let _ = d.args.Accept();
            }
            let _ = d.deferral.Complete();
        }
        self.enable(main, true);
        self.owner(d.view, main).set_focus();
        self.next_dialog(main, proxy);
    }
}

/// Diálogos nativos, siempre modales respecto a su ventana.
mod native {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    type Proc = unsafe extern "system" fn(isize, u32, usize, isize) -> isize;
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
        fn DialogBoxParamW(
            instance: isize,
            template: *const u16,
            owner: isize,
            proc: Proc,
            param: isize,
        ) -> isize;
        fn SetDlgItemTextW(dialog: isize, id: i32, text: *const u16) -> i32;
        fn GetDlgItemTextW(dialog: isize, id: i32, text: *mut u16, max: i32) -> u32;
        fn SetWindowTextW(window: isize, text: *const u16) -> i32;
        fn SetWindowLongPtrW(window: isize, index: i32, value: isize) -> isize;
        fn GetWindowLongPtrW(window: isize, index: i32) -> isize;
        fn EndDialog(dialog: isize, result: isize) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> isize;
    }
    fn wide(s: &str) -> Vec<u16> {
        s.chars()
            .take(2000)
            .collect::<String>()
            .encode_utf16()
            .chain([0])
            .collect()
    }

    struct Prompt {
        title: Vec<u16>,
        message: Vec<u16>,
        value: Vec<u16>,
        result: String,
    }

    unsafe extern "system" fn prompt_proc(
        dialog: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        const INIT: u32 = 0x110;
        const COMMAND: u32 = 0x111;
        const USER_DATA: i32 = -21;
        if message == INIT {
            SetWindowLongPtrW(dialog, USER_DATA, lparam);
            let state = &*(lparam as *const Prompt);
            SetWindowTextW(dialog, state.title.as_ptr());
            SetDlgItemTextW(dialog, 1001, state.message.as_ptr());
            SetDlgItemTextW(dialog, 1002, state.value.as_ptr());
            return 1;
        }
        if message == COMMAND && matches!(wparam & 0xffff, 1 | 2) {
            let ok = wparam & 0xffff == 1;
            let state = GetWindowLongPtrW(dialog, USER_DATA) as *mut Prompt;
            if ok && !state.is_null() {
                let mut buffer = vec![0u16; 8192];
                let n = GetDlgItemTextW(dialog, 1002, buffer.as_mut_ptr(), buffer.len() as i32)
                    as usize;
                (*state).result = String::from_utf16_lossy(&buffer[..n]);
            }
            EndDialog(dialog, ok as isize);
            return 1;
        }
        0
    }

    pub fn show(
        owner: isize,
        kind: i32,
        host: &str,
        message: &str,
        default: &str,
    ) -> (bool, String) {
        const OK_CANCEL: u32 = 1;
        const INFO: u32 = 0x40;
        const QUESTION: u32 = 0x20;
        const WARNING: u32 = 0x30;
        const FOREGROUND: u32 = 0x10000;
        unsafe {
            if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT.0 {
                let mut state = Prompt {
                    title: wide(&format!("{host} pregunta")),
                    message: wide(message),
                    value: wide(default),
                    result: String::new(),
                };
                let ok = DialogBoxParamW(
                    GetModuleHandleW(std::ptr::null()),
                    101 as *const u16,
                    owner,
                    prompt_proc,
                    &mut state as *mut Prompt as isize,
                ) == 1;
                return (ok, state.result);
            }
            let (title, body, flags) = if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT.0 {
                (format!("{host} dice"), message.to_string(), INFO)
            } else if kind == COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM.0 {
                (
                    format!("{host} pregunta"),
                    message.to_string(),
                    OK_CANCEL | QUESTION,
                )
            } else {
                (format!("¿Salir de {host}?"), "Es posible que los cambios no se guarden.\n\nAceptar: salir.  Cancelar: quedarse.".into(), OK_CANCEL | WARNING)
            };
            (
                MessageBoxW(
                    owner,
                    wide(&body).as_ptr(),
                    wide(&title).as_ptr(),
                    flags | FOREGROUND,
                ) == 1,
                String::new(),
            )
        }
    }
}
