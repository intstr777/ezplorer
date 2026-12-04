# Ezplorer

[English](README.md) | **한국어**

Rust로 만든 Windows용 듀얼 패인 파일 관리자입니다.
[fman](https://github.com/mherrmann/fman)(MIT License)의 동작을 분석해 Rust로 새로 구현했으며,
Windows 기본 탐색기처럼 폴더 트리도 함께 보여 줍니다.

Ezplorer는 **CraftAnything**으로 제작했습니다. CraftAnything으로 fman 소스를 분석하고
Rust 애플리케이션으로 새로 만들었습니다.

## 주요 기능

- **듀얼 패인 + 폴더 트리**: 두 패인이 탐색기식 사이드바(트리)를 함께 씁니다.
- **GoTo on Steroids (Ctrl+P)**: 폴더 이름 몇 글자만 입력하면 방문 기록과 자주 쓰는 폴더 중에서 찾아 바로 이동합니다.
- **명령 팔레트**: 모든 명령을 이름으로 검색해 실행합니다.
- **타이핑 필터 / 빠른 검색**: 목록에서 바로 입력해 걸러 내거나 찾아갑니다.
- **fman 형식의 키 바인딩 파일**(JSON)
- **압축 파일을 폴더처럼 탐색**: zip, 7z, rar, tar, cab 등. ZIP은 직접 수정할 수도 있습니다.
- **FTP / FTPS / SFTP** 원격 사이트. 비밀번호는 Windows 자격 증명 관리자에 저장됩니다.
- Windows 기본 우클릭 메뉴, 파일 작업, 썸네일과 미리보기, 클립보드 연동
- **포터블 모드**: `ezplorer.exe` 옆에 `portable.txt` 파일이 있으면 설정을 `data\` 폴더에 저장합니다.

동작 규칙의 자세한 설명은 [MECHANICS.md](MECHANICS.md)(영문)에 있습니다.

## 빌드

[Rust](https://rustup.rs/)(MSVC 툴체인)가 필요합니다.

```powershell
cargo build --release
# 실행 파일: target\release\ezplorer.exe
```

포터블 배포본(x64 / ARM64)을 만들려면:

```powershell
rustup target add x86_64-pc-windows-msvc aarch64-pc-windows-msvc
.\build_portable.ps1            # 둘 다
.\build_portable.ps1 -Arch x64  # 하나만
```

## 라이선스

[MIT License](LICENSE)

이 프로젝트는 Michael Herrmann의 [fman](https://github.com/mherrmann/fman)
(Copyright (c) 2026 Michael Herrmann, MIT License)을 바탕으로 합니다.
원작의 저작권 및 허가 고지는 [LICENSE](LICENSE)에 함께 포함되어 있습니다.

Ezplorer는 fman 및 fman.io와 제휴 관계가 없는 독립 프로젝트입니다.
