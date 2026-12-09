# Windows·Linux 동시 변경

- **MUST** 사용량·갱신·예약·오류 계약을 변경할 때는 공통 Rust 구현에서 수정하고 Windows 트레이와 Linux GNOME 패널에 같은 동작을 연결한다.
  - why: 두 앱은 같은 사용량 스냅샷을 받고 각 화면에서 따로 표시한다.
  - ✅ 조회 주기와 예약 동작은 `src/monitor.rs`에서 공유하고, 표시 계약이 바뀌면 Windows 메뉴·위젯과 GNOME 표시를 한 변경으로 갱신한다. `evidence: src/monitor.rs:25` `evidence: src/main.rs:45` `evidence: src/windows.rs:447` `evidence: extension/display.js:19`

- **MUST** OS별 기능은 해당 플랫폼에서 구현하고 다른 OS의 대응 경로를 확인한다. 대응 기능이 없는 OS 전용 기능은 그 경계를 문서화한다.
  - why: 작업 표시줄·로그인 시 실행·GNOME 확장 설치는 플랫폼별 API와 수명주기가 다르다.
  - ✅ Windows 위치 조정은 Win32 창에서, Linux 위치 조정은 GNOME 확장에서 맡는다. `evidence: src/windows.rs:142` `evidence: extension/panel.js:107`

- **MUST** 변경한 동작을 두 OS의 진입점에서 검증하고 실행하지 못한 OS와 검증 범위를 작업 결과에 명시한다.
  - why: 한 OS의 컴파일로는 상대 OS의 실행기, CLI 탐색, 화면 상태를 확인할 수 없다.
  - ✅ 각 OS에서 `cargo test --locked`를 실행한다. Windows에서는 배포용 실행 파일를 빌드하고 트레이·작업 표시줄 변경을 확인한다. Linux 표시 변경에는 `gjs -m tests/test_display.js`를 실행한다. `evidence: tests/windows_cli.rs:28` `evidence: tests/test_display.js:1`
