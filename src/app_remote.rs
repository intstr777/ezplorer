//! The two panes and FTP / FTPS / SFTP sites: where the window hands remote places and items
//! to `remote::worker` (never waiting on it), and shows what comes back. The protocol code is
//! in `remote/`, the site manager and host key question in `remote_ui.rs`.

use super::*;
use crate::remote::{self, ops, vault, worker, Login, Secrets, Site};
use crate::remote_ui::{self, SitesWindow};

/// A transfer or change under way on a site, for the status bar.
pub(super) struct RemoteOp {
    pub id: u64,
    pub title: String,
    pub label: String,
    pub done: u64,
    pub total: u64,
}

impl App {
    fn site(&self, id: &str) -> Option<Site> {
        self.settings.remote_sites.iter().find(|s| s.id == id).cloned()
    }

    /// The picked remote rows as items for the protocol code (one site only).
    fn remote_items(&self, paths: &[PathBuf]) -> Option<(String, Vec<ops::Item>)> {
        let mut site: Option<String> = None;
        let mut items = Vec::new();
        for p in paths {
            let (s, path) = remote::split(p)?;
            if site.get_or_insert_with(|| s.clone()) != &s {
                return None;
            }
            let row = self.tabs.iter().flat_map(|t| t.visible.iter()).find(|e| &e.path == p);
            items.push(ops::Item { path, is_dir: row.is_some_and(|e| e.is_dir), size: row.map_or(0, |e| e.size) });
        }
        Some((site?, items))
    }

    fn start_remote(&mut self, ctx: &Context, site: &str, title: &str, work: worker::Work) -> bool {
        match worker::run(site, work) {
            Some(id) => {
                self.remote_ops.push(RemoteOp { id, title: title.to_string(), label: String::new(), done: 0, total: 0 });
                ctx.request_repaint();
                true
            }
            None => {
                self.dialog = Some(Dialog::Message(worker::NOT_CONNECTED.to_string()));
                false
            }
        }
    }

    /// Copies or moves when a site is on either side. True when it started.
    pub(super) fn remote_transfer(&mut self, ctx: &Context, paths: Vec<PathBuf>, dest: PathBuf, copy: bool) -> bool {
        let to_site = remote::split(&dest);
        let from_site = paths.iter().any(|p| remote::is_remote(p));
        if from_site && paths.iter().any(|p| !remote::is_remote(p)) {
            self.dialog = Some(Dialog::Message("원격 항목과 이 컴퓨터의 항목은 따로 옮겨 주세요.".to_string()));
            return false;
        }
        if !from_site && paths.iter().any(|p| archive::inside(p)) {
            self.dialog = Some(Dialog::Message("압축파일 안의 항목은 먼저 폴더로 꺼낸 다음 올려 주세요.".to_string()));
            return false;
        }
        if !from_site && archive::browsable(&dest) {
            self.dialog = Some(Dialog::Message("원격 항목은 압축파일 안에 바로 넣을 수 없습니다. 먼저 폴더로 받아 주세요.".to_string()));
            return false;
        }
        let verb = if copy { "복사" } else { "이동" };
        match (from_site, to_site) {
            // this computer -> a site
            (false, Some((site, dir))) => {
                let work = ops::upload(site.clone(), paths, dir, !copy);
                self.start_remote(ctx, &site, &format!("올리기({verb})"), work)
            }
            (true, to) => {
                let Some((site, items)) = self.remote_items(&paths) else {
                    self.dialog = Some(Dialog::Message("서로 다른 원격 사이트의 항목은 따로 옮겨 주세요.".to_string()));
                    return false;
                };
                match to {
                    Some((dest_site, dir)) if dest_site == site => {
                        if !copy && items.iter().all(|i| remote::parent_path(&i.path).as_deref() == Some(dir.as_str())) {
                            return false; // moved where it already is
                        }
                        let work = ops::within(site.clone(), items, dir, !copy);
                        self.start_remote(ctx, &site, verb, work)
                    }
                    Some(_) => {
                        self.dialog = Some(Dialog::Message(
                            "서로 다른 원격 사이트 사이에서는 바로 옮길 수 없습니다. 먼저 이 컴퓨터의 폴더로 받은 다음 올려 주세요.".to_string(),
                        ));
                        false
                    }
                    None => {
                        let work = ops::download(site.clone(), items, dest, !copy);
                        self.start_remote(ctx, &site, &format!("받기({verb})"), work)
                    }
                }
            }
            (false, None) => false,
        }
    }

    /// A Windows job that touches a site goes to the site instead. True when it was taken.
    pub(super) fn remote_job(&mut self, ctx: &Context, op: &Op) -> bool {
        match op {
            Op::Copy { items, dest } | Op::Move { items, dest } if items.iter().chain([dest]).any(|p| remote::is_remote(p)) => {
                let copy = matches!(op, Op::Copy { .. });
                self.remote_transfer(ctx, items.clone(), dest.clone(), copy);
                true
            }
            Op::Rename { item, new_name } if remote::is_remote(item) => {
                if let Some((site, path)) = remote::split(item) {
                    self.start_remote(ctx, &site, "이름 바꾸기", ops::rename(site.clone(), path, new_name.clone()));
                }
                true
            }
            Op::New { dest, name, folder } if remote::is_remote(dest) => {
                if !folder {
                    self.dialog = Some(Dialog::Message("원격 폴더에는 새 텍스트 문서를 바로 만들 수 없습니다. 이 컴퓨터에서 만든 다음 올려 주세요.".to_string()));
                } else if let Some((site, dir)) = remote::split(dest) {
                    // F7's name is kept exactly; "새 폴더" gets a number when taken
                    let named = self.named_new.remove(&dest.join(name));
                    self.start_remote(ctx, &site, "새 폴더", ops::mkdir(site.clone(), dir, name.clone(), !named));
                }
                true
            }
            Op::Delete { items } | Op::Recycle { items, .. } if items.iter().any(|p| remote::is_remote(p)) => {
                // a server has no Recycle Bin: always asked
                self.dialog = Some(Dialog::DeleteRemote(items.clone()));
                true
            }
            Op::MoveTo { pairs } if pairs.iter().any(|(a, b)| remote::is_remote(a) || remote::is_remote(b)) => true,
            _ => false,
        }
    }

    pub(super) fn remote_delete(&mut self, ctx: &Context, items: Vec<PathBuf>) {
        match self.remote_items(&items) {
            Some((site, items)) => {
                self.start_remote(ctx, &site, "삭제", ops::delete(site.clone(), items));
            }
            None => self.dialog = Some(Dialog::Message("서로 다른 원격 사이트의 항목은 따로 지워 주세요.".to_string())),
        }
    }

    /// A remote file opened: fetched to a private temporary folder, then opened in its program.
    pub(super) fn remote_open(&mut self, ctx: &Context, p: PathBuf) {
        if let Some((site, items)) = self.remote_items(std::slice::from_ref(&p)) {
            if let Some(item) = items.into_iter().next() {
                self.start_remote(ctx, &site, "여는 중", ops::open(item));
            }
        }
    }

    /// What Windows does for local items but a site can't: said in the status bar instead.
    pub(super) fn remote_refusal(&mut self, a: &Action) -> Option<&'static str> {
        let here = self.current_dir().is_some_and(|d| remote::is_remote(&d));
        let any = |paths: &[PathBuf]| paths.iter().any(|p| remote::is_remote(p));
        match a {
            Action::Cut | Action::Copy if here => Some("원격 항목은 F5(복사)·F6(이동)이나 끌어다 놓기로 옮기세요"),
            Action::Properties(_) | Action::OpenTerminal | Action::Extract(_) if here => Some("원격 폴더에서는 쓸 수 없는 기능입니다"),
            Action::EditPicked if here => Some("원격 파일은 이 컴퓨터로 복사한 다음 편집하세요"),
            Action::DragOut(paths) if any(paths) => {
                self.dragging = None;
                self.drop_target = None;
                Some("원격 항목은 창 밖으로 끌어낼 수 없습니다. 다른 쪽 창의 폴더로 끌어다 놓으세요")
            }
            Action::ShellMenu(req) if any(&req.paths) || req.names.iter().any(|n| n.starts_with(remote::SCHEME)) => {
                Some("원격 항목에는 Windows의 오른쪽 클릭 메뉴가 없습니다")
            }
            Action::OpenNewWindow(p) if remote::is_remote(p) => Some("원격 사이트는 새 창에서 열 수 없습니다"),
            Action::NewWindowAt(Location::Folder(p)) if remote::is_remote(p) => Some("원격 사이트는 새 창에서 열 수 없습니다"),
            _ => None,
        }
    }

    /// Connects to a saved site and shows it in `pane`; asks for what is missing first.
    pub(super) fn connect_site(&mut self, ctx: &Context, id: &str, pane: usize) {
        let Some(site) = self.site(id) else { return };
        if worker::is_connected(id) {
            let start = self.site_start(&site);
            self.in_pane(pane, |app| app.navigate(Location::Folder(remote::place(id, &start)), true));
            return;
        }
        if worker::is_connecting(id) {
            return;
        }
        if let Some(problem) = site.problem() {
            self.open_sites(ctx, Some(id), Some(problem.to_string()));
            return;
        }
        let mut secrets = Secrets::default();
        match site.login {
            Login::Password => {
                secrets.password = if site.remember { vault::load(id, vault::Secret::Password) } else { None };
                if secrets.password.is_none() {
                    self.open_sites(ctx, Some(id), Some("비밀번호를 입력하고 '연결'을 누르세요.".to_string()));
                    return;
                }
            }
            // a key without a passphrase needs nothing; one with gets asked when it fails
            Login::KeyFile => secrets.passphrase = if site.remember { vault::load(id, vault::Secret::Passphrase) } else { None },
            Login::Anonymous => {}
        }
        self.after_connect.insert(id.to_string(), pane);
        self.note(ctx, format!("{}에 연결하는 중...", site.title()));
        worker::connect(site, secrets);
    }

    fn site_start(&self, site: &Site) -> String {
        if !site.start_dir.trim().is_empty() {
            return remote::normal(&site.start_dir);
        }
        self.remote_homes.get(&site.id).cloned().unwrap_or_else(|| "/".to_string())
    }

    pub(super) fn open_sites(&mut self, ctx: &Context, select: Option<&str>, note: Option<String>) {
        self.addr_editing = false;
        ctx.memory_mut(|m| m.stop_text_input());
        self.sites_window = Some(SitesWindow::new(&self.settings.remote_sites, select, note));
        ctx.request_repaint();
    }

    fn keep_site(&mut self, site: &Site, secrets: &Secrets) {
        let sites = &mut self.settings.remote_sites;
        match sites.iter_mut().find(|s| s.id == site.id) {
            Some(s) => *s = site.clone(),
            None => sites.push(site.clone()),
        }
        if site.remember {
            let saved = [(vault::Secret::Password, &secrets.password), (vault::Secret::Passphrase, &secrets.passphrase)];
            for (which, value) in saved {
                if let Some(v) = value {
                    if let Err(e) = vault::save(&site.id, which, v) {
                        self.dialog = Some(Dialog::Message(e));
                    }
                }
            }
        } else {
            vault::forget(&site.id);
        }
    }

    pub(super) fn sites_request(&mut self, ctx: &Context, request: remote_ui::Request) {
        use remote_ui::Request;
        match request {
            Request::Close => self.sites_window = None,
            Request::Save(site, secrets) => self.keep_site(&site, &secrets),
            Request::Delete(id) => {
                worker::disconnect(&id);
                vault::forget(&id);
                self.settings.remote_sites.retain(|s| s.id != id);
            }
            Request::Disconnect(id) => {
                worker::disconnect(&id);
                self.note(ctx, "연결을 끊었습니다");
            }
            Request::Connect(site, mut secrets) => {
                self.keep_site(&site, &secrets);
                // what wasn't typed comes from the store
                if site.remember {
                    if secrets.password.is_none() {
                        secrets.password = vault::load(&site.id, vault::Secret::Password);
                    }
                    if secrets.passphrase.is_none() {
                        secrets.passphrase = vault::load(&site.id, vault::Secret::Passphrase);
                    }
                }
                if site.login == Login::Password && secrets.password.is_none() {
                    if let Some(w) = &mut self.sites_window {
                        w.note = Some("비밀번호를 입력하세요.".to_string());
                    }
                    return;
                }
                if let Some(w) = &mut self.sites_window {
                    w.note = None;
                }
                self.after_connect.insert(site.id.clone(), self.active);
                worker::connect(site, secrets);
            }
        }
    }

    /// What the connections did since the last frame, the host key question and the manager.
    pub(super) fn remote_poll(&mut self, ctx: &Context) {
        for event in worker::poll() {
            match event {
                worker::Event::Connected { site, home } => {
                    self.remote_homes.insert(site.clone(), home);
                    if let Some(pane) = self.after_connect.remove(&site) {
                        self.sites_window = None;
                        if let Some(s) = self.site(&site) {
                            let start = self.site_start(&s);
                            self.in_pane(pane, |app| app.navigate(Location::Folder(remote::place(&site, &start)), true));
                            self.note(ctx, format!("{}에 연결했습니다", s.title()));
                        }
                    }
                    // panes already showing the site read it again
                    for i in 0..self.tabs.len() {
                        if matches!(&self.tabs[i].loc, Location::Folder(p) if remote::split(p).is_some_and(|(s, _)| s == site)) {
                            self.in_pane(i, |app| app.reload_select(&[]));
                        }
                    }
                }
                worker::Event::Failed { site, error } => {
                    self.after_connect.remove(&site);
                    match &mut self.sites_window {
                        Some(w) => w.note = Some(error),
                        None => self.open_sites(ctx, Some(&site), Some(error)),
                    }
                }
                worker::Event::HostKey { question, reply } => self.host_keys.push_back((question, reply)),
                worker::Event::Learned { site, mode } => {
                    // the FTP data mode that worked: tried first next time
                    if let Some(s) = self.settings.remote_sites.iter_mut().find(|s| s.id == site) {
                        s.ftp_learned = Some(mode);
                    }
                }
                worker::Event::Progress { op, label, done, total } => {
                    if let Some(o) = self.remote_ops.iter_mut().find(|o| o.id == op) {
                        (o.label, o.done, o.total) = (label, done, total);
                    }
                }
                worker::Event::Finished { op, result } => {
                    let title = self.remote_ops.iter().find(|o| o.id == op).map(|o| o.title.clone()).unwrap_or_default();
                    self.remote_ops.retain(|o| o.id != op);
                    match result {
                        Ok(outcome) => {
                            if !outcome.message.is_empty() {
                                self.note(ctx, outcome.message);
                            }
                            for i in 0..self.tabs.len() {
                                if matches!(&self.tabs[i].loc, Location::Folder(p) if outcome.refresh.contains(p)) {
                                    self.in_pane(i, |app| app.reload_select(&[]));
                                }
                            }
                            self.tree_cache.clear();
                            if let Some(file) = outcome.open {
                                if let Err(e) = platform::open_path(&file) {
                                    self.dialog = Some(Dialog::Message(e));
                                }
                            }
                        }
                        Err(e) if e == remote::CANCELLED => self.note(ctx, format!("{title}을(를) 취소했습니다")),
                        Err(e) => self.dialog = Some(Dialog::Message(format!("{title} 실패\n\n{e}"))),
                    }
                }
            }
        }
        if let Some((question, _)) = self.host_keys.front() {
            if let Some(answer) = remote_ui::host_key_box(ctx, question) {
                if let Some((_, reply)) = self.host_keys.pop_front() {
                    let _ = reply.send(answer);
                }
            }
        } else if let Some(mut window) = self.sites_window.take() {
            let requests = window.show(ctx, &self.settings.remote_sites);
            self.sites_window = Some(window);
            for r in requests {
                self.sites_request(ctx, r);
            }
        }
        if !self.remote_ops.is_empty() || self.after_connect.values().next().is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }

    /// The sidebar's 원격 사이트: each saved site (a dot when connected) and the manager.
    pub(super) fn remote_nodes(&mut self, ui: &mut Ui, current: &Location) {
        let ctx = ui.ctx().clone();
        let pic = self.pic(&ctx, NETWORK_FOLDER, false, 18.0, ThumbKind::Icon);
        let r = nav_row(ui, "원격 사이트", 0, Some(self.remote_open), NodeIcon::Network, pic, false, false);
        if r.toggle || r.clicked {
            self.remote_open = !self.remote_open;
        }
        if !self.remote_open {
            return;
        }
        let here = current.path().and_then(|p| remote::split(p)).map(|(s, _)| s);
        for site in self.settings.remote_sites.clone() {
            let r = nav_row(ui, &site.title(), 1, None, NodeIcon::Network, pic, here.as_deref() == Some(site.id.as_str()), false);
            remote_ui::connected_mark(ui, r.rect, worker::is_connected(&site.id));
            if r.clicked {
                self.connect_site(&ctx, &site.id, self.active);
            }
            if r.middle {
                let other = self.other_pane();
                self.connect_site(&ctx, &site.id, other);
            }
            if r.secondary {
                self.open_sites(&ctx, Some(&site.id), None);
            }
        }
        let r = nav_row(ui, "사이트 관리자...", 1, None, NodeIcon::Network, pic, false, false);
        if r.clicked {
            self.open_sites(&ctx, None, None);
        }
    }

    /// Transfers under way, with a button to stop each.
    pub(super) fn remote_status(&mut self, ui: &mut Ui) {
        for op in &self.remote_ops {
            ui.add_space(16.0);
            let percent = if op.total > 0 { format!(" {}%", (op.done * 100 / op.total.max(1)).min(100)) } else { String::new() };
            ui.label(RichText::new(format!("{}: {}{}", op.title, op.label, percent)).size(12.5).color(theme::accent()));
            if ui.small_button("취소").clicked() {
                worker::cancel(op.id);
            }
        }
    }
}

/// A site's place in the address bar and titles.
pub(super) fn remote_title(p: &Path) -> String {
    match remote::split(p) {
        Some((id, path)) if path == "/" => worker::site_of(&id).map(|s| s.title()).unwrap_or_else(|| "/".to_string()),
        Some((_, path)) => remote::name_of(&path),
        None => String::new(),
    }
}
