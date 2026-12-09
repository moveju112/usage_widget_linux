# Windows·Linux 동시 변경

- **MUST** 사용량·갱신·예약·오류 계약을 변경할 때는 공통 Rust 구현에서 수정하고 Windows 트레이와 Linux GNOME 패널에 같은 동작을 연결한다.
  - why: 두 앱은 같은 사용량 스냅샷을 받고 각 화면에서 따로 표시한다.
  - ✅ 조회 주기와 예약 동작은 `src/monitor.rs`에서 공유하고, 표시 계약이 바뀌면 Windows 메뉴·위젯과 GNOME 표시를 한 변경으로 갱신한다. `evidence: src/monitor.rs:28` `evidence: src/main.rs:48` `evidence: src/windows.rs:787` `evidence: extension/display.js:19`

- **MUST** 사용자가 쓸 수 있는 기능은 Windows와 Linux 둘 다 제공한다. 자동·수동 업데이트, 예약 편집, Claude 이벤트 입력, SSH 송수신, 표시 설정을 한쪽에서 변경하면 반대쪽에서도 같은 사용 흐름과 결과를 확인한다. 한쪽만 지원하는 기능은 사용자 승인 없이 출시하지 않는다.
  - why: 설치·로그인·화면에는 OS별 API를 쓰지만 사용자가 할 수 있는 일은 같아야 한다.
  - ✅ 두 플랫폼의 업데이트는 같은 GitHub 릴리스에서 각 OS 자산을 고르고 동일한 무결성 검사를 사용한다. `evidence: src/update.rs:116`

- **MUST** 변경한 동작을 두 OS의 진입점에서 검증하고 실행하지 못한 OS와 검증 범위를 작업 결과에 명시한다.
  - why: 한 OS의 컴파일로는 상대 OS의 실행기, CLI 탐색, 화면 상태를 확인할 수 없다.
  - ✅ 각 OS에서 `cargo test --locked`를 실행한다. Windows에서는 배포용 실행 파일을 빌드하고 트레이·작업 표시줄 변경을 확인한다. Linux 표시 변경에는 `gjs -m tests/test_display.js`를 실행한다. `evidence: tests/windows_cli.rs:46` `evidence: tests/test_display.js:1`
