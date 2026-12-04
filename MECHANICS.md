# Ezplorer — rule sheet

How Ezplorer behaves and why: rules taken from Windows' documented behaviour and public APIs,
from black-box tests of File Explorer on Windows 11, from fman (MIT, github.com/mherrmann/fman),
and from the author's own design choices.

## Start-up options (observed)

Source: File Explorer's command-line switches, as documented and as observed in tests.

| Rule | Value | Source |
|---|---|---|
| Argument separator | `,` (comma); text inside `"` quotes is kept together; surrounding blanks trimmed | observed |
| Argument buffer | 260 characters (MAX_PATH, 0x104) | observed |
| Switch comparison | case-insensitive (`StrCmpICW`) | observed |
| `/N` | new window (flag 0x1) | observed |
| `/E` | explorer view with the folder tree (flag 0x8) | observed |
| `/EXPAND` | expand the tree to the folder (flag 0x10) | observed |
| `/ROOT,<path>` | the next argument becomes the root of the window | observed |
| `/SELECT,<path>` | open the parent folder and select the item (flag 0x4) | observed |
| `/SEPARATE` | separate process (we always run in our own process) | observed |
| Bare path | opens that folder; a relative path is combined with the current directory (`PathCombineW`) | observed |
| No path given | opens CSIDL 5 = the Documents folder (`SHGetFolderLocation(0,5,...)`) | observed |
| Window class | `CabinetWClass` (folder windows) | observed |
| Address-bar history | stored under `Explorer\TypedPaths` | registry |

## File list (estimated)

| Rule | Value |
|---|---|
| Folders before files | yes (estimated) |
| Name order | "natural" order: numbers inside names compare by value (file2 < file10), case-insensitive — as Windows' `StrCmpLogicalW` |
| Size column | whole KB rounded up, with thousands separators, e.g. `1 KB`, `1,234 KB`; folders show nothing (estimated) |
| Status-bar size | 3 significant digits: `512바이트`, `1.23KB`, `12.3MB`, `123GB` — as Windows' `StrFormatByteSizeW/Ex` |
| Hidden files | hidden by default, can be shown (estimated) |
| File-name extensions | shown by default in this version (estimated; Windows hides known ones by default) |
| Copy into the same folder | `이름 - 복사본.ext`, then `이름 - 복사본 (2).ext` (estimated) |
| New folder name | `새 폴더`, then `새 폴더 (2)` (estimated) |
| Delete | moves to the Recycle Bin; Shift+Delete deletes for good after a question (estimated) |
| Forbidden name characters | `\ / : * ? " < > |` |
| Auto refresh | the open folder is re-read when its change time moves (checked every 1.5 s; the original uses change notifications `SHChangeNotifyRegister`) |
| Address-bar history length | 25 typed paths (estimated) |
| Typing letters | filters the list (see "Typing filter"; replaced the old jump-to-name) |
| Drive bar turns red | when 90 % full (estimated) |

## Right-click menus (Windows' own)

Every item menu (sidebar, file list, home page and drive tiles) is built by Windows itself:
the item is parsed with `SHParseDisplayName`, bound with `SHBindToParent`, and its
`IContextMenu` (from `IShellFolder::GetUIObjectOf`) fills a popup menu with
`QueryContextMenu(CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME)` (Shift adds `CMF_EXTENDEDVERBS`).
Menu messages are passed to `IContextMenu3::HandleMenuMsg2` so "보내기", "새로 만들기" and
icon items fill in. 내 PC uses the shell name `::{20D04FE0-3AEA-1069-A2D8-08002B30309D}`
(its documented CLSID); 홈 uses `shell:::{f874310e-b6b7-47dc-bc84-b9e6b38f5903}`.

| Rule | Value |
|---|---|
| Right-click on a sidebar item | moves the view to that item first, then shows the menu (observed in File Explorer) |
| Verbs Ezplorer runs itself | open / explore (open inside this window), opennewwindow, rename |
| Everything else | run by Windows (`InvokeCommand`), then the view refreshes |
| pintohome / unpinfromhome | Windows pins it, and Ezplorer's sidebar favourites follow |
| Menu style | the classic menu (what Windows 11's new menu shows under "추가 옵션 표시"); the new compact menu is drawn only by File Explorer itself and is not offered to other programs |
| Empty-area menu in the file list | still Ezplorer's own (보기, 정렬 기준, 새로 고침, 붙여넣기, 새로 만들기, 터미널, 속성) |
## File operations (Windows' own)

Copy, move, paste, drag-and-drop, delete, permanent delete, rename and new folder / text file
all go through shell32's `IFileOperation` (CLSID FileOperation), the component File Explorer
uses, on a worker thread with the window as owner. Windows draws the progress window, the
"파일 바꾸기 또는 건너뛰기" conflict window and the delete questions.

| Rule | Value |
|---|---|
| Copy/move into the same folder | `FOF_RENAMEONCOLLISION` → "이름 - 복사본" |
| Copy/move elsewhere | Windows' conflict window |
| Delete | `FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE`; asks only if the Recycle Bin's "삭제 확인" setting is on (`SHGetSettings(SSF_NOCONFIRMRECYCLE)`) |
| Shift+Delete | permanent delete; Windows asks "이 파일/폴더를 완전히 삭제하시겠습니까?" |
| New folder / text file | `NewItem` with `FOF_RENAMEONCOLLISION` ("새 폴더 (2)"), then rename in place |
| Drop from another program | same drive moves, another drive copies (as File Explorer) |
| Drag inside Ezplorer | moves; Ctrl forces copy; across an archive's edge it copies, inside one ZIP it moves |
| Drag out of the window | as soon as the pointer leaves the window, or is over another program's window lying on top of this one (`WindowFromPoint` + `GetAncestor(GA_ROOT)` is not this window), shell32's own drag and drop takes over (`SHDoDragDrop` with shell32's data object): the desktop, File Explorer and any program that takes files decide copy or move as they do for File Explorer's drags; items inside archives offer copy only; Ezplorer never deletes after such a drop itself |
| Changing a file's extension | asks "확장명을 변경하면 파일을 사용하지 못하게 될 수도 있습니다." |
| First start | hidden files and extensions follow Windows' folder options (`SSF_SHOWALLOBJECTS`, `SSF_SHOWEXTENSIONS`) |
| Undo list | each finished item is reported by `IFileOperationProgressSink`; up to 50 steps. Undo of copy/new = to Recycle Bin, of move/rename = move/rename back, of delete = restore from the Recycle Bin; permanent deletes can't be undone |

## Keyboard shortcuts

Read from the window's real key presses (WM_KEYDOWN, through a window subclass), because the
window library turns Shift+Delete into "cut", Ctrl+Shift+C into plain "copy" and drops
Ctrl+V when the clipboard holds no text. Key repeats are ignored for these.

| Keys | Action |
|---|---|
| Delete | to the Recycle Bin (Ctrl+D no longer does this, at the person's request) |
| Space | select or unselect the cursor's item; the cursor stays (see "Space selection") |
| Insert | the same, then on to the next item |
| Ctrl+D / Esc | clear the selection |
| Shift+Delete | delete for good (Windows asks) |
| Ctrl+Z / Ctrl+Y | undo / redo |
| Ctrl+X / Ctrl+C / Ctrl+V | cut / copy / paste through Windows' file clipboard, shared with every program (Ctrl+Insert copy, Shift+Insert paste) |
| Ctrl+Shift+C | copy as path |
| Ctrl+Shift+N | new folder |
| Ctrl+R | refresh (F5 copies to the other pane now) |
| Ctrl+Shift+1..8 / Ctrl+mouse wheel | view size (1-2 large, 3-4 medium, 5 list, 6-8 details) |
| Ctrl+. | hidden items shown / hidden |
| Alt+P / Alt+Shift+P | side pane on/off |
| Alt+Enter | properties |
| Menu key / Shift+F10 | Windows' right-click menu for the selection |
| F4 | the picked files in the editor from 설정 > 일반 > 편집기 (empty = Notepad, one window per file; any other editor gets all files at once); folders and files inside archives are left out |
| F5 / F6 | copy / move the picked items into the other pane's folder (Windows' copy, with its questions; Ctrl+Z undoes) |
| F7 | a box asks for the name; the folder is made in the focused pane with it (no renaming afterwards); a taken name is refused |
| Ctrl+Tab / Ctrl+Shift+Tab / Tab / Shift+Tab | the focus to the other pane (tabs are gone); in a text box Tab stays the box's own, and Tab never moves the keyboard onto buttons or boxes |
| Ctrl+B | sidebar hidden / shown (`toggle_sidebar`, can be rebound) |
| Ctrl+N | new window |
| Ctrl+Shift+E | show the open folder in the tree |
| Ctrl+, | the settings window |
| PgUp / PgDown | to the top / bottom row on screen, from there a screen further (one row stays in view); on the first or last row, to the first or last item; icon views keep the column |
| Shift+PgUp / Shift+PgDown | the same, widening the selection |
| Ctrl+PgUp / Ctrl+PgDown | the same, moving only the cursor |
| (no key; palette) | address bar → search box → file list (F6 moves to the other pane now) |
| F11 | full screen |
| Ctrl+Space / Ctrl+arrows | select or unselect the focused item / move without selecting |
| F2, Enter, Backspace, Alt+←/→/↑, Ctrl+A, Ctrl+L, Alt+D, Ctrl+F, Ctrl+E, F3, Home, End, arrows, Esc | as before (Backspace and Esc work on the typing filter first while it shows) |

## Two panes sharing one sidebar (the person's design)

Code: `app.rs` (`panes`, `pane_header`, `focus_pane`, `in_pane`). Not taken from File Explorer, which
has one list; the rules come from the person's request (2026-11-23), the numbers are Ezplorer's own.

| Rule | Value | Source |
|---|---|---|
| Layout | sidebar, then two panes side by side split by a vertical line; the side pane (preview / details) stays on the far right | the person's request |
| Split | half and half; dragging the line moves it (each pane keeps at least 15 %); double click puts it back in the middle; kept in settings | estimated |
| Line between panes | 7 px wide hit area, 1 px line, accent and 2 px while pointed at | estimated |
| Pane header | 30 px: icon, folder name, full path; the focused pane's has a 2 px accent line on top | estimated |
| Focus | a click (any button) in a pane, or Ctrl+Tab / Tab (with or without Shift); menus lying over a pane don't move it | the person's request |
| What follows the focus | address bar, search box, back / forward / up, command bar, status bar, side pane, window title, every key | the person's request |
| Sidebar (tree, favourites) | opens the place in the focused pane only; middle click opens it in the other pane and keeps the focus | the person's request; middle click is Ezplorer's own |
| Pane without the focus | keeps its place and selection; selection drawn grey, no cursor, no renaming there | estimated (as an inactive window) |
| Dragging to the other pane | onto its empty space puts the items in its folder; same drive moves, another drive / an archive copies, Ctrl copies | File Explorer's drop rule |
| Changes | both panes follow changes to their folders (checked every 1.5 s) and after every Ezplorer operation; a deleted folder's pane goes to its parent | Ezplorer's own |
| Enter on several folders | the first in this pane, the second in the other, any more in new windows | estimated |
| Start | left pane as before; the right pane starts in its own last folder when the app starts where it left off, otherwise where the left one does | estimated |
| Picked items (F4, F5, F6) | the selection, Space-marked or not; with nothing selected, the cursor's item | the person's request |
| Where F4-F7 work | only in a folder: on 홈 and 내 PC (drives) nothing happens; F5/F6 with a drive among the items do nothing | the person's request |
| F5/F6 when the other pane isn't a folder, or is the same folder | nothing, with a note in the status bar | estimated |
| Sort and column widths | each pane its own: a column title or the 정렬 menu changes the focused pane only; dragging a column edge resizes that pane's columns only; 설정's 정렬 기준/순서 set both panes; kept in settings (`right_sort`, `right_col_w`; none = like the left pane) | the person's request (2026-11-28) |
| Folders first | folders stay above files in every sort and in both directions (descending flips the order inside each group only) | the person's request (2026-11-28); File Explorer does the same |
| 홈 / 내 PC tiles by keys | arrows move the selection between tiles (left/right one along, up/down to the nearest tile in the row above/below), Home/PgUp the first, End/PgDown the last; the first key picks the first tile; Enter opens it; the menu key shows its menu; the tile scrolls into view | the person's request (2026-11-28); File Explorer's 내 PC works the same way |
| Details columns | 이름, 크기, 수정한 날짜, 유형 (search results: 위치 after 크기) | the person's request |
| Tabs | removed; `new_tab`, `close_tab`, `next_tab`, `tab_1`... in an older key file are skipped without a message | the person's request |
| Sidebar hidden | Ctrl+B by default (any key in 설정 > 단축키), also 설정 > 모양 > 사이드바 표시 | the person's request; Ctrl+B as in VS Code |

## Portable release

Built by `build_portable.ps1`: an optimised program without a console window, the C runtime built in (only Windows' own system files are needed), into `dist\Ezplorer-portable\` and `dist\Ezplorer-portable-<arch>.zip`. A `portable.txt` beside `ezplorer.exe` makes it keep settings, key bindings, visit history and ZIP staging copies in `data\` there instead of %APPDATA% / %LOCALAPPDATA%; deleting it goes back to AppData. Built on and for Windows ARM64 (the only Rust target installed).

## Typing filter (following fman)

Code: `namefilter.rs`, `app.rs` (`Tab::set_filter`, `filter_box`, `handle_input`). From the fman analysis
(`D:\Workspace\CraftAnything\fman\app\FILTER_SPEC.md`: fman's `FilterBar`, `DirectoryPaneWidget._on_key_pressed`,
`SortedFileSystemModel._accepts`).

| Rule | Value | Source |
|---|---|---|
| Starting it | any letter typed in a folder's list that isn't a shortcut; no mode to turn on | fman `_on_key_pressed` |
| Key order | while it shows: Backspace takes a letter off, Esc closes it; then shortcuts; then letters into the filter | fman (Backspace); Esc first is Ezplorer's, as Esc is a shortcut here |
| Which items stay | name (not path) searched anywhere, case ignored, the text read as a regular expression (`.`, `^`, `$`, `[...]`, `*`, `+`, `?`, `{m,n}`, `( | )`, `\d \w \s`); folders too; AND with hidden items | fman `_accepts` (`re.search`, IGNORECASE) |
| A pattern that isn't valid | searched as plain text | Ezplorer's own (fman's reaction never observed) |
| Cursor | stays if its name starts with the text, else the first name that does (plain text, case ignored), else stays | fman `FilterBar` |
| Space | can't be typed: Space selects | fman |
| Korean / input methods | letters being composed show (underlined) without filtering; filtering when finished; the input method stays on while the list has the keyboard | fman `inputMethodEvent` |
| Box | bottom-right of the pane's list, 5 px in, clear of the scroll bar; 28 px high, at least 120 px wide; accent edge in the focused pane | fman 5 px; size estimated |
| Ends | Esc, the last letter backspaced, or any move to another folder (open, back, up, Ctrl+P, sidebar); opening a file, arrows, Space, Ctrl+A keep it | fman `_on_location_changed` |
| Per pane | each pane has its own | Ezplorer's own (two panes) |

## Network shares

Code: `network.rs`, `fsops::list_dir`, `app.rs` (`network_poll`, `network_nodes`). Windows' own pieces: the share list
of a computer (netapi32 `NetShareEnum`), Windows' login window for a share (mpr `WNetAddConnection3W`, interactive,
the same window File Explorer shows), and the shell's 네트워크 folder for the computers network discovery finds.

| Rule | Value | Source |
|---|---|---|
| Getting there | type `\\컴퓨터` or `\\컴퓨터\공유` in the address bar (Ctrl+L), or the sidebar's 네트워크, or Ctrl+P after a visit; a share can be pinned to 즐겨찾기 like any folder | the person's request (2026-11-28) |
| `\\컴퓨터` | lists that computer's shared folders (not printers, not hidden `C$`-style shares); "이 컴퓨터가 공유한 폴더가 없습니다." when none | Windows' share list |
| Up | folder -> parent folder -> share -> `\\컴퓨터` -> 내 PC | Ezplorer's own (Windows' own parent stops at the share) |
| Address bar | 네트워크 > 컴퓨터 > 공유 > folders | as File Explorer |
| Login | access denied, wrong password or no session (errors 5, 86, 1219, 1244, 1326): Windows' login window, once per place until Refresh (Ctrl+R) or going there again; cancelling shows "로그인을 취소했습니다." | Windows |
| Slow or missing computers | network folders are listed off the window's thread ("네트워크에서 읽는 중..."); not watched for changes (Ctrl+R refreshes; Ezplorer's own operations refresh both panes) | Ezplorer's own |
| Sidebar 네트워크 | below 내 PC; opening it looks for computers again (seconds); lists computers opened before (last 20) and the ones found; each opens to its shares | File Explorer's 네트워크; remembering is Ezplorer's own |

## FTP, FTPS and SFTP

Code, communication apart from the window: `remote/mod.rs` (sites, places, the `Client` trait, data modes,
name encodings), `remote/ftp/` (FTP / FTPS, Ezplorer's own: `control.rs` commands and replies, `data.rs` the
four data connections, `listing.rs` MLSD / Unix / DOS listings, `names.rs` filename bytes and encodings),
`remote/log.rs` (the communication log), `remote/sftp.rs` (SFTP, separate from FTP), `remote/vault.rs` (passwords), `remote/worker.rs` (a thread per
connection), `remote/ops.rs` (transfers and changes). Window: `remote_ui.rs` (site manager, host key question),
`app_remote.rs` (panes, sidebar, status bar). Tests: `remote/tests.rs` against `remote/testserver.rs` (local
SFTP and FTP servers on 127.0.0.1).

| Rule | Value | Source |
|---|---|---|
| Libraries | Ezplorer's own FTP code (std sockets) + `native-tls` (FTPS) + `encoding_rs` (filenames) — `suppaftp` was dropped: it had no EPRT and turned names into UTF-8 text, losing the bytes of CP949 names; `russh` 0.44 + `russh-sftp` 2 (SFTP), `keyring` 3 (OS store), `tokio` (SFTP's runtime) | chosen for Windows x64, Windows ARM64 and macOS: Rust code plus each OS's own TLS and credential store; russh stays on 0.44, the last release with pure-Rust cryptography (newer ones need ring/aws-lc, which need clang/CMake on Windows ARM64) |
| Site manager | Ctrl+Shift+O (`remote_sites`), the sidebar's 원격 사이트 > 사이트 관리자..., right click on a site | the person's request (2026-11-28) |
| Login choices | FTP / FTPS: 비밀번호 (default), 익명 (user `anonymous`); SFTP: 비밀번호 (default), SSH 개인 키 파일 + passphrase; the form shows only the fields of the chosen way | the person's request |
| Port | 21 for FTP / FTPS, 22 for SFTP; a port left at the old default follows a protocol change, one typed by hand stays | Ezplorer's own |
| Passwords | only in the OS store (Windows Credential Manager / macOS Keychain, service `Ezplorer`, account `<site>:password` or `<site>:passphrase`) when "저장" is ticked; never in settings.json; unticking removes them | the person's request |
| FTPS | explicit TLS (AUTH TLS); certificate and host name checked by the OS's trusted roots; a certificate that fails stops the connection, nothing is sent unprotected; a server without TLS is told plainly | the person's request |
| SFTP host key | checked against Ezplorer's own `known_hosts` (beside settings.json) and, read only, `~/.ssh/known_hosts`; a new key is shown with its SHA-256 fingerprint and trusted only on "신뢰하고 연결" (then remembered); a changed key is refused (no one-click trust) | the person's request; OpenSSH's rules |
| Waiting | every connection, listing and transfer on a thread of its own; the window never waits (listing shows "원격 서버에서 읽는 중...") | the person's request |
| Where they show | a site opens in the focused pane as `remote://<site>/<path>`; the pane header reads `sftp://user@host:port/path`; the address bar 사이트 > folders; Up / Backspace / double click work as on disk | Ezplorer's own |
| Copy / move | F5 / F6, drag between panes, Ctrl+V into a site folder; folders with everything in them; a taken name gets "(2)", nothing is overwritten; a move removes originals only after every copy arrived (local ones to the Recycle Bin); between two different sites: not directly | Ezplorer's own |
| Other changes | F7 / Ctrl+Shift+N folders, F2 rename, Delete (always asked: a site has no Recycle Bin; folders with contents), Enter opens a file through a private temporary copy | Ezplorer's own |
| Not on sites | Ctrl+C / Ctrl+X (use F5 / F6), Windows' right-click menu, properties, terminal, F4 edit, dragging out of the window, the search box, new windows | Ezplorer's own |
| Progress | the status bar: what, which file (n/total), percent, 취소; a cancelled FTP transfer opens its session again before the next request | Ezplorer's own |
| Dropped connections | a listing or job on a connection the server closed (idle FTP) opens it again once | Ezplorer's own |
| FTP data connection (per site, "데이터 연결") | 자동 (Auto, default), Passive (PASV), Extended Passive (EPSV), Active (PORT), Extended Active (EPRT); saved with the site (`ftp_mode`); sites saved before have Auto | the person's request (2026-11-28) |
| Auto order | IPv4: PASV → EPSV → PORT → EPRT; IPv6: EPSV → EPRT; the mode that worked last time first (`ftp_learned`, saved with the site, shown beside the box as "지난번 성공"); within a session the working mode is kept | the person's request |
| Next mode when | the mode is refused (500 / 501 / 502 / 504), the data connection fails (425 / 426, no connection, PASV reply unreadable), or the server drops / resets the control connection (os error 10054 = DaFTP on EPSV): then the socket is closed, the server connected to and logged in to again, and the next mode tried | the person's request |
| PASV address | a private, loopback or 0.0.0.0 address from a server reached at a public one: the server's own address instead (NAT), logged | FileZilla's rule |
| PORT / EPRT | listens on this PC's address on the way to the server (the control connection's local address), port chosen by Windows; waits 20 s for the server; only the server's own address is let in (others are closed and logged); a timeout explains Windows Firewall / NAT and suggests Passive or Auto; the listener closes after each transfer | the person's request |
| Replies | 125 / 150 = started, 226 / 250 = done; multi-line replies read to their end; 500 / 502 / 504 = "지원하지 않습니다" with the command | RFC 959 |
| Retries | a reading command (PWD, CWD, LIST, MLSD, NLST, RETR) is sent once more after a reconnection; a change (STOR, DELE, MKD, RMD, RNFR / RNTO) never is: "작업이 끝났는지 알 수 없어 다시 시도하지 않았습니다"; STOR may switch mode only before the server's 150 | the person's request |
| Listings | MLSD when FEAT lists MLST (LIST if MLSD is refused), else LIST in Unix `ls -l` or Windows / IIS style, NLST when LIST can't be read (folders found by CWD, at most 300); the listing is taken inside the folder (CWD first), so names with spaces work; a server without FEAT gets only basic commands | the person's request |
| Filename encoding (per site, "파일 이름 인코딩") | 자동 (default), UTF-8, CP949, EUC-KR, Shift-JIS; Auto: FEAT lists UTF8 → `OPTS UTF8 ON` and UTF-8; else a name that isn't UTF-8 is read as CP949 and new names are then written in CP949; UTF-8 chosen sends `OPTS UTF8 ON` always; CP949 and EUC-KR are both Windows code page 949 | the person's request |
| Name bytes | every listed name keeps the exact bytes the server sent, used for download, upload, rename, delete, CWD, MKD / RMD, so a name that doesn't decode (shown with �) is still reachable; a character the encoding lacks is refused, not mangled; CR / LF in a name is refused | the person's request |
| Communication log (사이트 관리자 > 통신 로그) | per site, last 3000 lines with times: connection and addresses, every command and reply, login result, FEAT, encoding, data mode and data address / port, blocked data connections, failures with their command, reconnections and mode switches; `PASS` / `ACCT` arguments always written as `****`; 모두 복사 / 지우기 | the person's request |
| os error 10054 | "서버가 '<command>' 명령을 처리하는 중에 연결을 강제로 끊었습니다 (os error 10054)" | the person's request |
| Cancel | 연결 취소 while connecting; a transfer's 취소 stops it between 64 KiB pieces (an active-mode wait too); a cancelled upload's partial file is deleted | Ezplorer's own |
| Timeouts | connect 15 s, a reply 30 s, data transfer reads / writes 60 s, active-mode wait 20 s | Ezplorer's own |

## Icons, thumbnails and previews (Windows' own)

| Part | How |
|---|---|
| Every icon (files, folders, drives, 홈, 내 PC, tabs, address bar, tree, tiles) | `IShellItemImageFactory::GetImage` with `SIIGBF_ICONONLY`, on a worker thread; files that share their type's icon are cached per extension (programs, shortcuts and icons keep their own) |
| Icon views and details pane | the same call with `SIIGBF_RESIZETOFIT`: the thumbnail from any installed thumbnail handler (photos, video, PDF, Office...), otherwise the icon |
| Preview pane (Alt+P) | the file type's preview handler, found with `AssocQueryStringW(ASSOCSTR_SHELLEXTENSION, {8895b1c6-b41f-4c1c-a562-0d564250836f})`, created out of process (prevhost) like File Explorer, initialised with a stream / item / file, drawn into a child window placed over the pane (`SetWindow`, `SetRect`, `DoPreview`) |
| No preview handler | Windows' large thumbnail only (`SIIGBF_THUMBNAILONLY`), else "미리 볼 수 없습니다." |
| Details pane (Alt+Shift+P) | large thumbnail and the properties; the preview and details panes replace each other, as in File Explorer |
| Drawn stand-in icons | only while Windows' picture is loading |
| Preview and Ezplorer's own pop-ups | the preview window hides while a menu, dialog or the command palette is open (menus are found as egui foreground layers), then comes back |
## Command list and key-binding file (following fman)

Every shortcut is now a command from one list (`commands.rs`, 80 commands, shown in
더 보기 메뉴 > 단축키 목록) bound to keys in a table; nothing is fixed in the code any more.

| Rule | Value | Source |
|---|---|---|
| File | `%APPDATA%\Ezplorer\Key Bindings.json` (made empty, `[]`, on first start) | fman: `%APPDATA%\fman\Plugins\User\Settings\Key Bindings.json` |
| Format | list of `{"keys": ["Ctrl+Shift+N"], "command": "new_folder", "args": {...}}` | fman `sanitize_key_bindings` |
| Keys used | only the first key of `keys` | fman `handle_shortcut` (keys[0]) |
| Wrong entries | skipped one by one with a message (not an object, no `keys`, empty `keys`, key not text, unknown key, no `command`, `command` not text, unknown command, `args` not an object); the rest still load | fman's 9 checks |
| Order | the person's file first, then the built-in File Explorer keys; the first match runs | fman `KeyBindings.load` prepends |
| Shortcut hints (tooltips, menus, list) | a command's first key not already taken by an earlier binding | fman `_get_shortcuts_for_command` |
| Key names | Ctrl/Control/Cmd, Shift, Alt + A-Z, 0-9, F1-F24, Enter/Return, Esc, Backspace, Tab, Space, PgUp, PgDown, Home, End, Up/Down/Left/Right, Insert/Ins, Delete/Del, Apps/Menu, Plus, Minus, Comma (or `,`), Period (or `.`), Slash, Backslash, Backtick, Semicolon, Quote, OpenBracket, CloseBracket (any case) | Enter≡Return as in fman |
| Reload | automatically when the file is saved (checked every 1.5 s), or 더 보기 메뉴 > 단축키 다시 불러오기 | estimated |
| While typing in a box | only Ctrl/Alt/function-key shortcuts of commands meant for that (tabs, address, search, refresh, back/forward, panes) | estimated |
| Held keys | only cursor commands repeat | estimated |

## Command palette (following fman)

Code: `palette.rs`, written from the rules in the fman analysis sheet.

| Rule | Value | Source |
|---|---|---|
| Opens with | Ctrl+Shift+P (`command_palette`, can be rebound), or 더 보기 메뉴 > 명령 팔레트 | fman Key Bindings (Windows).json; the menu entry is Ezplorer's own |
| Candidates | commands that can do something in the current view (left/right cursor commands only in icon and list views) | fman `CommandPalette._get_all_commands` (visible commands) |
| Names searched | the Korean title and the default English alias made from the name (`copy_path` → "Copy path") | fman `ApplicationCommand.aliases`; showing both on one row is Ezplorer's own |
| Tiers | 1: letters taken from word starts ("cp" → Copy path, "새폴" → 새 폴더); 2: all letters in order; case ignored | fman `CommandPalette._MATCHERS` |
| Order inside a tier | (length of the matched name, name) | fman `_suggest_commands` |
| Right side | every key of the command, minus keys an earlier binding took | fman `_get_shortcuts_for_command` |
| Memory | last search and command come back, selected for overtyping; cleared on cancel; not kept after the app closes | fman `CommandPalette.__call__` |
| Keys | Up/Down/PgUp/PgDown move, Tab fills in the name, Enter or click runs, Esc or a click outside cancels | fman `Quicksearch._on_key_pressed`; click outside is estimated |
| On typing | the list is rebuilt and the first row is selected | fman `_on_text_changed` |
| Rows | at least 7 when there are that many results; up to 12 | fman `_adjust_item_list_size`; 12 is estimated |
| While open | no other shortcut or typing filter runs | fman's palette is modal |

## Folder jump (following fman's go to)

Code: `goto.rs` (rules and box), `visits.rs` (history), `winsearch.rs` (index), `quicksearch.rs`
(the box shared with the palette). Written from the fman analysis, with the details of
`core/commands/goto.py` and `core/quicksearch_matchers.py` read from the installed fman.

| Rule | Value | Source |
|---|---|---|
| Opens with | Ctrl+P (`go_to`, can be rebound), or 더 보기 메뉴 > 폴더로 바로 가기 | fman Key Bindings (Windows).json; the menu entry is Ezplorer's own |
| History | `Visited Paths.json` beside settings.json, {path: count}; one entry whatever the case | fman `GoToListener`; the case merge is Ezplorer's own |
| What counts | each time a tab shows another folder (click, back, forward, address bar, jump); not the folder the app opens in | fman `on_path_changed`, `is_first_path_change` |
| Size limit | over 500 entries → keep the 250 most visited, recount them 1..n by old count | fman `_shrink_visited_paths` |
| Cleanup | 0.01 s of existence checks per folder change; folders on a drive that isn't connected are kept | fman `_remove_nonexistent`; keeping those is Ezplorer's own |
| Few entries (2 or fewer) | add the home folder's visible folders and the system drive's non-empty ones, count 0 | fman `_get_default_paths` |
| Full path typed | existing folder → itself, then its folders; otherwise the folders of its parent | fman `_gather_dirs` |
| Normalising | `~`, `.`/`..`, trailing spaces, `X:` → `X:\`; `%NAME%` and `/` are accepted too | fman `_normalize_query`; the last two are Ezplorer's own |
| Otherwise | history, plus Windows Search from 3 letters | fman `_gather_dirs` |
| Windows Search query | folders whose name starts with the text, TOP 5 ordered by display path; keep at most 10 | fman `find_folders_starting_with` |
| Path from the index | `System.ItemUrl`, NOT fman's `System.ItemPathDisplay`: on this Korean Windows 0 of 10 sampled display paths existed (translated names), all 10 URL paths did | live read-only query |
| Index coverage here | folders under C:\Users are indexed, D: has none; those appear once visited or typed as a path | live read-only query |
| Order | (-visits, length, lower-case path) | fman `_sorted` |
| Tiers | path starts with → folder name starts with → contains → letters in order | fman `SuggestLocations._MATCHERS` |
| Korean names | 다운로드, 문서 etc. match in tiers 2-3 and show beside the path; the sidebar's six known folders are always candidates | Ezplorer's own |
| Home | shown as `~\...` unless the text starts with the home folder's parent | fman `_filter_matching` |
| Tab | the row's text plus `\` | fman `_get_tab_completion` |
| Accept | the selected row; with no rows, the typed path; a missing folder leaves the history with its children | fman `GoTo.__call__` |
| A file's path typed | shows the file in its folder instead of starting it | Ezplorer's own |
| Waiting | searching runs off the window's thread; Enter or Tab pressed early waits for the list; the index gets at most 0.7 s | Ezplorer's own (estimated time) |

## Space selection (following fman, inside File Explorer's selection)

In fman the cursor and the selection are always separate. In File Explorer the selection
follows the cursor. Ezplorer stays like File Explorer until Space or Insert is used; from
then on the selection is kept (shown with a tick) and the cursor (blue frame) moves by itself.

| Rule | Value | Source |
|---|---|---|
| Space | flips only the item under the cursor, except right after selecting (next row); the cursor stays | fman `ToggleSelection`, Key Bindings.json |
| Space right after selecting (a move, click, Shift range, Ctrl+click on, Select all, Invert selection, the result of a file operation) | keeps everything selected, the cursor's item included, and starts a kept selection | Ezplorer's own (estimated; fman has no selection that follows the cursor): asked for by the person |
| Space again, or after the cursor moved on its own | flips only the cursor's item | follows from fman `ToggleSelection` |
| Insert (numpad Insert too) | flip, then move to the next item | fman `move_cursor_down` with toggle_selection, Key Bindings (Windows).json |
| Ctrl+D | clears the selection; nothing is deleted | fman `Deselect`, Key Bindings (Windows).json |
| While a selection is kept | arrows, Home, End and the typing filter's cursor move only the cursor | fman's separate cursor |
| Shift+arrows, Shift+click while kept | add the range | Ezplorer's own (fman flips each item instead) |
| A plain click, a click on empty space, Esc, another folder | ends the kept selection | File Explorer's behaviour |
| Copy, cut, delete, right-click menu | act on the selected items; with nothing selected they do nothing | Ezplorer's own for safety (fman falls back to the cursor's item) |
| Enter, F2 while kept | act on the cursor's item; a rename keeps the selection | fman `open` / `rename` use the file under the cursor |
| List changes (refresh, sort, rename, delete) | selection and cursor stay on their items; a removed item's row keeps the cursor | fman's cursor is bound to the file |
| Cancelled delete | the selection stays | Ezplorer's own |

## Archives as folders (Windows' own components)

Code: `archive.rs`. Evidence: the registry of this computer and
read/write probes on scratch archives (test scripts not included in this repository).

| Rule | Value | Source |
|---|---|---|
| Which files open like folders | the type's default program id is `CompressedFolder` (zip), `ArchiveFolder` (7z, rar, tar, gz, tgz, bz2, tbz2, xz, txz, zst, tzst, cpio) or `CABFolder` (cab) | registry; `AssocQueryStringW(ASSOCSTR_PROGID)`; a type given to another app opens in that app, as in File Explorer |
| Listing | `SHCreateItemFromParsingName("C:\x.zip\docs")`, `BHID_EnumItems`; size and date from `System.Size`, `System.DateModified` | live probe |
| Folder inside | `SFGAO_FOLDER` without `SFGAO_STREAM` | live probe |
| Opening a folder inside | Ezplorer navigates itself | observed: Windows asks the host's shell browser, else starts File Explorer |
| Windows' menu inside | 열기 and 탐색 carry no verb: the default item, and the top two items when a folder is selected, are handled by Ezplorer; so are cut, copy, paste, delete and a CAB's verbless 복사 | real-menu test (17 cases) |
| Opening a file inside | the item's default menu command: Windows unpacks it to %TEMP% and starts its program | live test with a marker script |
| Download mark | carried to copies (`Zone.Identifier`) | live probe |
| Copy out | `IFileOperation`; CAB through the destination's drop handler (`IDropTarget`) | probe: IFileOperation aborts for CAB |
| Into a ZIP | written by Ezplorer (`zipfile.rs`), copy or move; other formats are read only | see "Changing ZIP files" |
| End of a ZIP write | closing the app waits for it (up to 120 s, estimated) | Ezplorer's own |
| Delete inside a ZIP | permanent; Ezplorer asks "완전히 삭제" first, then removes the entries itself; never a recycle | Windows' delete fails for UTF-8 Korean names |
| Undo | a copy out only; nothing that changed an archive | Ezplorer's own |
| Rename, new item inside | refused | items have no SFGAO_CANRENAME; NewItem aborts |
| Password | Windows' own "암호 입력" window | live probe |
| Archive inside an archive | copied to a private temporary folder, browsed read only under its on-screen path, removed when the app closes | read only and the removal are Ezplorer's own |
| Unsafe names | names with a path step are left out (Windows hides them too); Windows itself renames `a:b` to `a_b` when copying | live probe |
| 압축 모두 풀기 | the archive's `extract` menu command (Windows' wizard); not for CAB or nested archives | live test |
| Thumbnails, preview inside | not made, so nothing is unpacked unasked | Ezplorer's own |
| Search inside | by name, at most 64 folders deep | estimated |
| Automatic refresh | when the archive file's change time moves | estimated |

## Settings window (following VS Code's layout)

Code: `settings.rs` (the pages and options as data), `settings_ui.rs`, `theme.rs`. The layout was
built from the person's description "VS Code style"; VS Code itself was not inspected (estimated).

| Rule | Value |
|---|---|
| Opens / closes | Ctrl+, (`open_settings`, can be rebound), gear button, 더 보기 > 설정 / Ctrl+, again, Esc, X, click outside |
| Pages | 일반, 모양, 단축키; a new page is one `Page` entry |
| Search | across every page, with a count beside each page |
| Applying | at once, saved at once; only changed keys are written, so two windows keep each other's changes |
| Changed setting | coloured edge and 기본값으로; default hidden/extension values follow Windows' folder options |
| 일반 | start place, archives as folders, hidden items, extensions, folders first, sort key and order |
| 모양 | theme (Windows / light / dark), 6 accents, zoom 80-150 %, list font 12-16, row height 24/30/38, view, sidebar, side pane, status bar |
| Theme "Windows 설정 따름" | `AppsUseLightTheme`, looked at every 2 s |
| Not themed | Windows' own menus, dialogs and preview handlers |
| Changing a shortcut | press keys, Enter saves, Esc cancels; the new key replaces the command's keys and is taken from another command after a warning |
| Removing a built-in key | written as `{"keys":[key],"command":"none"}` |
| Broken key file | never overwritten; 모두 기본값으로 keeps a `.bak` |

## Changing ZIP files

Code: `zipfile.rs`. Why Ezplorer doesn't leave this to Windows (measured on this computer with
21 delete cases, each parsed and enumerated): zipfldr can't delete an entry whose non-ASCII name
is stored as UTF-8 (flag bit 11); the same names in CP949 and all ASCII names delete fine. A
move by `IFileOperation` is copy + delete, so it stopped with 0x80004005 after copying, and
"다시 시도" then met its own copy ("already exists").

| Rule | Value | Source |
|---|---|---|
| Writing | a new file beside it, read back (count, names, CRC; added files unpacked), then `ReplaceFileW` | Ezplorer's own |
| Entries that stay | copied byte for byte; compression and passwords unchanged | ZIP format |
| New files | Deflate, names in UTF-8 (bit 11), ZIP64 when needed | ZIP format |
| Names read as | UTF-8 with bit 11, else the OEM code page (949 here) | matches what Windows lists in the test |
| Changed meanwhile | nothing is replaced | Ezplorer's own |
| Directory not read completely, split or overlapping entries | refused, nothing changed | Ezplorer's own |
| ZIP in use | retried for 10 s | estimated |
| Kept | creation time, attributes, download mark | `ReplaceFileW` |
| Folder whose last entry leaves | gets an entry of its own, so it stays | Ezplorer's own |

## Cut, copy and paste with archives

Code: `transfer.rs`, `staging.rs`.

| From -> to | Copy | Cut |
|---|---|---|
| ZIP -> folder | Windows unpacks | unpacked to a private folder, CRC checked, moved by Windows (its conflict window); only entries whose copy was reported moved leave the ZIP |
| ZIP -> same ZIP | new entry (" - 복사본" in the same folder) | one write: there and gone at once |
| ZIP -> other ZIP | entries copied packed | written there first, then removed here |
| Folder -> ZIP | packed and checked | then the originals go to the Recycle Bin; skipped or changed ones stay |
| 7z, RAR, TAR, CAB -> anywhere | copy | refused at Ctrl+X with the reason (Windows offers no cut there either) |
| ZIP in a ZIP | copy | refused: the inner one is read only |
| Anything -> 7z, RAR, TAR, CAB | refused | refused |

Same name inside a ZIP: replace / skip / keep both / cancel (cancel changes nothing at all).
Pasting where it was cut: nothing happens. A second Ctrl+V during a move is ignored.

## Clipboard

Code: `clipboard.rs`, `outbox.rs`. Windows' own file clipboard (OLE), tested with a second process
running shell32's "paste" command, which stands in for the desktop.

| Rule | Value | Source |
|---|---|---|
| Formats | shell32's data object (CF_HDROP, Shell IDList Array) + `Preferred DropEffect` (2 cut, 5 copy) | Windows shell clipboard formats |
| Archive items | at once with Ezplorer's note; as real unpacked files when ready (status bar says so) | Ezplorer's own |
| A cut from a ZIP pasted elsewhere | leaves the ZIP only after the paster signals a move (`Logical Performed DropEffect` etc.) and the checked copy has gone | cross-process probe |
| After Ezplorer pastes a cut | the clipboard is only cleared; NEVER send `Paste Succeeded` = move | probe: shell32's data object answers it by recycling its files, skipped ones included |
| On closing | copies and file cuts stay; an unpasted cut from a ZIP is withdrawn (the ZIP is untouched) | Ezplorer's own |
| Private copies | `%LOCALAPPDATA%\Ezplorer\Staging`; removed after 24 h unless they may be the only copy | estimated time |
| Off the clipboard | a cut's copies stay 10 more minutes | estimated |
