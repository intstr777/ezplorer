//! The window's side of FTP / FTPS / SFTP: the site manager (사이트 관리자), the question about
//! a server's SSH host key, and how sites are named on screen. It only talks to the protocol
//! code through `remote::worker`; nothing here touches the network.

use crate::remote::{self, DataMode, Login, NameEncoding, Protocol, Secrets, Site};
use crate::theme;
use eframe::egui::{self, vec2, Align, Color32, Context, Frame, Id, Key, Layout, Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui};
use std::path::{Path, PathBuf};

/// What the site manager asks the window to do.
pub enum Request {
    /// Keep the site; a typed password goes to the OS store when "remember" is on.
    Save(Site, Secrets),
    Delete(String),
    Connect(Site, Secrets),
    Disconnect(String),
    Close,
}

pub struct SitesWindow {
    selected: Option<usize>,
    draft: Site,
    password: String,
    passphrase: String,
    /// The OS store already holds a password / passphrase for the selected site.
    stored: (bool, bool),
    pub note: Option<String>,
    focus_password: bool,
    /// The selected site's communication log is open.
    pub show_log: bool,
}

/// Where the password is kept, in the person's words.
pub fn store_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "키체인"
    } else {
        "Windows 자격 증명 관리자"
    }
}

impl SitesWindow {
    /// The manager, on `select` when given (with a note, e.g. "비밀번호를 입력하세요").
    pub fn new(sites: &[Site], select: Option<&str>, note: Option<String>) -> Self {
        let mut w = Self {
            selected: None,
            draft: Site { id: Site::new_id(), ..Default::default() },
            password: String::new(),
            passphrase: String::new(),
            stored: (false, false),
            note,
            focus_password: false,
            show_log: false,
        };
        let index = select.and_then(|id| sites.iter().position(|s| s.id == id)).or(if sites.is_empty() { None } else { Some(0) });
        if let Some(i) = index {
            w.pick(sites, i);
            w.focus_password = select.is_some();
        }
        w
    }

    fn pick(&mut self, sites: &[Site], i: usize) {
        self.selected = Some(i);
        self.draft = sites[i].clone();
        self.password.clear();
        self.passphrase.clear();
        self.stored = (
            self.draft.remember && remote::vault::load(&self.draft.id, remote::vault::Secret::Password).is_some(),
            self.draft.remember && remote::vault::load(&self.draft.id, remote::vault::Secret::Passphrase).is_some(),
        );
    }

    fn secrets(&self) -> Secrets {
        let typed = |s: &String| (!s.is_empty()).then(|| s.clone());
        Secrets { password: typed(&self.password), passphrase: typed(&self.passphrase) }
    }

    pub fn show(&mut self, ctx: &Context, sites: &[Site]) -> Vec<Request> {
        let mut out = Vec::new();
        let screen = ctx.screen_rect();
        let size = vec2(820.0, 560.0).min(screen.size() - vec2(32.0, 32.0)).max(vec2(420.0, 320.0));
        let frame = Frame::default().fill(theme::surface()).corner_radius(8).inner_margin(Margin::same(16)).stroke(Stroke::new(1.0_f32, theme::border()));
        let shown = egui::Modal::new(Id::new("remote_sites")).frame(frame).show(ctx, |ui| {
            ui.set_width(size.x - 32.0);
            ui.set_height(size.y - 32.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("원격 사이트 (FTP · FTPS · SFTP)").size(19.0).color(theme::text()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("  닫기  ").clicked() {
                        out.push(Request::Close);
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                self.list(ui, sites, &mut out);
                ui.separator();
                ui.vertical(|ui| {
                    ScrollArea::vertical().id_salt("site_form_scroll").auto_shrink([false, false]).show(ui, |ui| self.form(ui, sites, &mut out));
                });
            });
        });
        if self.show_log {
            self.log_window(ctx);
            return out;
        }
        let popup = ctx.memory(|m| m.any_popup_open());
        if !popup && (ctx.input(|i| i.key_pressed(Key::Escape)) || shown.backdrop_response.clicked()) {
            out.push(Request::Close);
        }
        out
    }

    fn list(&mut self, ui: &mut Ui, sites: &[Site], out: &mut Vec<Request>) {
        ui.vertical(|ui| {
            ui.set_width(210.0);
            ScrollArea::vertical().id_salt("site_list").max_height(ui.available_height() - 40.0).show(ui, |ui| {
                for (i, site) in sites.iter().enumerate() {
                    let on = remote::worker::is_connected(&site.id);
                    let label = format!("{} {}", if on { "●" } else { "○" }, site.title());
                    let resp = ui.add_sized([200.0, 26.0], egui::Button::new(label).selected(self.selected == Some(i)));
                    if resp.on_hover_text(format!("{} · {}:{}", site.protocol.label(), site.host, site.port)).clicked() {
                        self.pick(sites, i);
                        self.note = None;
                    }
                }
                if sites.is_empty() {
                    ui.label(RichText::new("아직 사이트가 없습니다.").color(theme::subtext()));
                }
            });
            ui.horizontal(|ui| {
                if ui.button("새 사이트").clicked() {
                    self.selected = None;
                    self.draft = Site { id: Site::new_id(), ..Default::default() };
                    self.password.clear();
                    self.passphrase.clear();
                    self.stored = (false, false);
                    self.note = None;
                }
                if let Some(i) = self.selected {
                    if ui.button("삭제").clicked() {
                        out.push(Request::Delete(sites[i].id.clone()));
                        self.selected = None;
                        self.draft = Site { id: Site::new_id(), ..Default::default() };
                    }
                }
            });
        });
    }

    fn form(&mut self, ui: &mut Ui, sites: &[Site], out: &mut Vec<Request>) {
        let _ = sites;
        // edges, so every box reads as a place to type (the password one included)
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0_f32, theme::border());
        ui.visuals_mut().widgets.inactive.weak_bg_fill = theme::bar();
        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0_f32, theme::accent());
        let d = &mut self.draft;
        let field_w = (ui.available_width() - 130.0).clamp(180.0, 420.0);
        egui::Grid::new("site_form").num_columns(2).spacing(vec2(12.0, 10.0)).show(ui, |ui| {
            ui.label("이름");
            ui.add(TextEdit::singleline(&mut d.name).hint_text("예: 회사 NAS").desired_width(field_w));
            ui.end_row();

            ui.label("프로토콜");
            let mut protocol = d.protocol;
            egui::ComboBox::from_id_salt("protocol").width(field_w).selected_text(protocol.label()).show_ui(ui, |ui| {
                for p in Protocol::ALL {
                    ui.selectable_value(&mut protocol, p, p.label());
                }
            });
            if protocol != d.protocol {
                d.set_protocol(protocol);
            }
            ui.end_row();

            ui.label("서버 주소");
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut d.host).hint_text("예: ftp.example.com 또는 192.168.0.10").desired_width(field_w - 90.0));
                ui.label("포트");
                let mut port = d.port.to_string();
                if ui.add(TextEdit::singleline(&mut port).desired_width(56.0)).changed() {
                    d.port = port.trim().parse().unwrap_or(0);
                }
            });
            ui.end_row();

            // the ways to log in follow the protocol; password is the default
            ui.label("로그인 방식");
            ui.horizontal(|ui| {
                for login in d.protocol.logins() {
                    ui.radio_value(&mut d.login, *login, login.label());
                }
            });
            ui.end_row();

            if d.login != Login::Anonymous {
                ui.label("사용자 이름");
                ui.add(TextEdit::singleline(&mut d.user).desired_width(field_w));
                ui.end_row();
            }
            match d.login {
                Login::Password => {
                    ui.label("비밀번호");
                    let hint = if self.stored.0 { "저장된 비밀번호 사용 (바꾸려면 입력)" } else { "" };
                    let r = ui.add(TextEdit::singleline(&mut self.password).password(true).hint_text(hint).desired_width(field_w));
                    if std::mem::take(&mut self.focus_password) {
                        r.request_focus();
                    }
                    ui.end_row();
                }
                Login::KeyFile => {
                    ui.label("개인 키 파일");
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(&mut d.key_file).hint_text("예: C:\\Users\\me\\.ssh\\id_ed25519").desired_width(field_w - 90.0));
                        if ui.button("찾아보기...").clicked() {
                            #[cfg(windows)]
                            if let Some(p) = crate::platform::pick_file("SSH 개인 키 파일 선택", &default_key_dir()) {
                                d.key_file = p.to_string_lossy().to_string();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Passphrase");
                    let hint = if self.stored.1 { "저장된 암호 사용 (바꾸려면 입력)" } else { "키에 암호가 없으면 비워 두세요" };
                    let r = ui.add(TextEdit::singleline(&mut self.passphrase).password(true).hint_text(hint).desired_width(field_w));
                    if std::mem::take(&mut self.focus_password) {
                        r.request_focus();
                    }
                    ui.end_row();
                }
                Login::Anonymous => {
                    ui.label("");
                    ui.label(RichText::new("사용자 이름 anonymous로 로그인합니다.").color(theme::subtext()));
                    ui.end_row();
                }
            }
            if d.login != Login::Anonymous {
                ui.label("");
                let what = if d.login == Login::KeyFile { "Passphrase" } else { "비밀번호" };
                ui.checkbox(&mut d.remember, format!("{what}를 {}에 저장", store_name()));
                ui.end_row();
            }

            ui.label("시작 폴더");
            ui.add(TextEdit::singleline(&mut d.start_dir).hint_text("비워 두면 로그인한 폴더").desired_width(field_w));
            ui.end_row();

            // FTP / FTPS only: how data connections are made, and how names are written
            if d.protocol != Protocol::Sftp {
                ui.label("데이터 연결");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("data_mode").width(220.0).selected_text(d.ftp_mode.label()).show_ui(ui, |ui| {
                        for m in DataMode::ALL {
                            ui.selectable_value(&mut d.ftp_mode, m, m.label());
                        }
                    });
                    if let (DataMode::Auto, Some(learned)) = (d.ftp_mode, d.ftp_learned) {
                        ui.label(RichText::new(format!("지난번 성공: {}", learned.label())).size(12.5).color(theme::subtext()));
                    }
                });
                ui.end_row();
                ui.label("파일 이름 인코딩");
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("name_encoding").width(220.0).selected_text(d.ftp_encoding.label()).show_ui(ui, |ui| {
                        for e in NameEncoding::ALL {
                            ui.selectable_value(&mut d.ftp_encoding, e, e.label());
                        }
                    });
                    ui.label(RichText::new("한글 이름이 깨지면 CP949").size(12.5).color(theme::subtext()));
                });
                ui.end_row();
            }
        });
        ui.add_space(6.0);
        let about = match d.protocol {
            Protocol::Ftp => "FTP는 암호화되지 않아 비밀번호와 파일이 그대로 오갑니다. 서버가 지원하면 FTPS나 SFTP를 쓰세요.",
            Protocol::Ftps => "TLS로 암호화하고, 서버의 인증서를 운영체제가 확인합니다. 확인되지 않는 인증서면 연결하지 않습니다.",
            Protocol::Sftp => "SSH로 암호화합니다. 처음 연결할 때 서버의 호스트 키 지문을 보여 드리고, 바뀌면 연결하지 않습니다.",
        };
        ui.label(RichText::new(about).size(12.5).color(theme::subtext()));
        if let Some(note) = &self.note {
            ui.add_space(4.0);
            ui.label(RichText::new(note).color(theme::danger()));
        }
        ui.add_space(10.0);
        let connected = remote::worker::is_connected(&d.id);
        let connecting = remote::worker::is_connecting(&d.id);
        let secrets = self.secrets();
        let mut saved = false;
        let mut open_log = false;
        let d = &mut self.draft;
        ui.horizontal(|ui| {
            let ready = d.problem().is_none() && !connecting;
            let connect = egui::Button::new(RichText::new(if connecting { "연결 중..." } else { "연결" }).color(theme::on_accent())).fill(theme::accent());
            if ui.add_enabled(ready, connect).clicked() {
                d.fix_login();
                out.push(Request::Connect(d.clone(), secrets.clone()));
            }
            if ui.add_enabled(d.problem().is_none(), egui::Button::new("저장")).clicked() {
                d.fix_login();
                out.push(Request::Save(d.clone(), secrets.clone()));
                saved = true;
            }
            if connected && ui.button("연결 끊기").clicked() {
                out.push(Request::Disconnect(d.id.clone()));
            }
            if connecting && ui.button("연결 취소").clicked() {
                out.push(Request::Disconnect(d.id.clone()));
            }
            if ui.button("통신 로그").on_hover_text("보낸 명령과 서버의 응답 (비밀번호는 기록하지 않습니다)").clicked() {
                open_log = true;
            }
            if let Some(why) = d.problem() {
                ui.label(RichText::new(why).size(12.5).color(theme::subtext()));
            }
        });
        if saved {
            self.note = Some("저장했습니다.".to_string());
        }
        if open_log {
            self.show_log = true;
        }
        let _ = ui.allocate_exact_size(vec2(0.0, 0.0), Sense::hover());
    }

    /// The selected site's communication log: commands, answers, data connections, failures.
    fn log_window(&mut self, ctx: &Context) {
        let (id, title) = (self.draft.id.clone(), self.draft.title());
        let lines = remote::log::lines(&id);
        let frame = Frame::popup(&ctx.style()).inner_margin(Margin::same(16));
        egui::Modal::new(Id::new("remote_log")).frame(frame).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 80.0).clamp(420.0, 900.0));
            ui.label(RichText::new(format!("통신 로그 — {title}")).size(17.0).color(theme::text()));
            ui.label(RichText::new("보낸 명령, 서버의 응답, 데이터 연결 방식과 주소, 재접속을 시간 순서로 보여 줍니다. 비밀번호는 기록하지 않습니다.").size(12.5).color(theme::subtext()));
            ui.add_space(6.0);
            Frame::default().fill(theme::bar()).inner_margin(Margin::same(8)).show(ui, |ui| {
                ScrollArea::both().id_salt("log_lines").max_height((ctx.screen_rect().height() - 260.0).clamp(160.0, 520.0)).stick_to_bottom(true).show(ui, |ui| {
                    if lines.is_empty() {
                        ui.label(RichText::new("아직 기록이 없습니다. 연결하면 여기에 쌓입니다.").color(theme::subtext()));
                    }
                    for line in &lines {
                        ui.label(RichText::new(line).monospace().size(12.0).color(theme::text()));
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("모두 복사").clicked() {
                    ui.ctx().copy_text(lines.join("\r\n"));
                }
                if ui.button("지우기").clicked() {
                    remote::log::clear(&id);
                }
                if ui.button("  닫기  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.show_log = false;
                }
            });
        });
        // new lines keep coming while it is open
        ctx.request_repaint_after(std::time::Duration::from_millis(300));
    }
}

fn default_key_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join(".ssh")).unwrap_or_default()
}

/// The question about an SSH host key; Some(answer) once answered.
pub fn host_key_box(ctx: &Context, q: &remote::HostKeyQuestion) -> Option<bool> {
    let mut answer = None;
    let frame = Frame::popup(&ctx.style()).inner_margin(Margin::same(18));
    egui::Modal::new(Id::new("host_key")).frame(frame).show(ctx, |ui| {
        ui.set_width(470.0);
        let where_ = if q.port == 22 { q.host.clone() } else { format!("{}:{}", q.host, q.port) };
        if q.changed {
            ui.label(RichText::new("서버의 호스트 키가 바뀌었습니다").size(17.0).color(theme::danger()));
            ui.add_space(6.0);
            ui.label(format!("{where_}의 키가 전에 연결했을 때와 다릅니다. 서버를 다시 설치했을 수도 있지만, 누군가 중간에서 연결을 가로채고 있을 수도 있습니다."));
            ui.label(RichText::new("서버 관리자에게 새 키의 지문을 확인하기 전에는 연결하지 마세요.").color(theme::danger()));
        } else {
            ui.label(RichText::new("처음 연결하는 서버입니다").size(17.0).color(theme::text()));
            ui.add_space(6.0);
            ui.label(format!("{where_}의 호스트 키를 아직 모릅니다. 아래 지문이 서버의 것과 같은지 확인한 다음 신뢰하세요."));
        }
        ui.add_space(8.0);
        ui.label(RichText::new(format!("{}  {}", q.algorithm, q.fingerprint)).monospace().color(theme::accent()));
        ui.add_space(12.0);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::right_to_left(Align::Center), |ui| {
            if ui.button("  연결하지 않음  ").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                answer = Some(false);
            }
            // a changed key is never accepted with one click
            if !q.changed {
                let trust = egui::Button::new(RichText::new("  신뢰하고 연결  ").color(theme::on_accent())).fill(theme::accent());
                if ui.add(trust).clicked() {
                    answer = Some(true);
                }
            }
        });
    });
    answer
}

/// A site place as people read it: "sftp://me@host/home/me".
pub fn display(p: &Path, sites: &[Site]) -> String {
    let Some((id, path)) = remote::split(p) else { return p.to_string_lossy().to_string() };
    match sites.iter().find(|s| s.id == id) {
        Some(s) => {
            let scheme = match s.protocol {
                Protocol::Ftp => "ftp",
                Protocol::Ftps => "ftps",
                Protocol::Sftp => "sftp",
            };
            let user = match s.login {
                Login::Anonymous => String::new(),
                _ if s.user.trim().is_empty() => String::new(),
                _ => format!("{}@", s.user.trim()),
            };
            let port = if s.port == s.protocol.default_port() { String::new() } else { format!(":{}", s.port) };
            format!("{scheme}://{user}{}{port}{path}", s.host.trim())
        }
        None => path,
    }
}

/// A real empty file with a remote file's extension, so Windows can give its type's icon.
pub fn icon_stand_in(ext: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("Ezplorer-remote").join("icons");
    let clean: String = ext.chars().filter(|c| c.is_alphanumeric()).take(16).collect();
    let file = dir.join(if clean.is_empty() { "file".to_string() } else { format!("file.{clean}") });
    if !file.exists() {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&file, b"");
    }
    file
}

/// A dot showing a site is connected.
pub fn connected_mark(ui: &Ui, rect: egui::Rect, on: bool) {
    if on {
        ui.painter().circle_filled(egui::pos2(rect.right() - 12.0, rect.center().y), 3.5, Color32::from_rgb(40, 170, 90));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_on_screen() {
        let site = Site { id: "s1".into(), host: "nas.local".into(), user: "me".into(), protocol: Protocol::Sftp, port: 2222, ..Default::default() };
        let sites = vec![site];
        assert_eq!(display(&remote::place("s1", "/home/me"), &sites), "sftp://me@nas.local:2222/home/me");

        let stand_in = icon_stand_in("pdf");
        assert!(stand_in.is_file() && stand_in.to_string_lossy().ends_with("file.pdf"));
    }
}
