# AI Usage Tray

Windows 작업 표시줄과 Linux GNOME 패널에 Claude Code와 Codex의 5시간·7일 사용량을 표시합니다. Linux는 GNOME Shell 46과 50을 지원합니다.

Claude Code가 Fable처럼 모델별 주간 한도를 알려주면 상세 메뉴에 함께 보여줍니다. 모델 사용량이 7일 전체 사용량보다 높으면 작업 표시줄 또는 패널에 모델 첫 글자 표시가 붙습니다. 이 값은 메인 PC의 Claude Code 캐시에서 읽습니다.

트레이 설정의 `상세 메뉴 모양`에서 `1안 · 서비스별 게이지`와 `3안 · 이중 링 카드`를 고를 수 있습니다.

## Windows 실행

[Windows x64 실행 파일](https://github.com/moveju112/usage_widget_ver2/releases/latest/download/ai-usage-tray-windows-x86_64.exe)을 내려받아 더블클릭하세요. 실행할 PC에는 Rust를 설치할 필요가 없습니다. Claude Code와 Codex CLI에는 각각 로그인해 두세요.

소스에서 빌드하려면 Windows에서 `cargo build --release --locked`를 실행하세요.

사용량은 주 모니터의 가로 작업 표시줄에 표시됩니다. 위젯 또는 알림 영역 아이콘을 클릭하면 상세 사용량이 열립니다. 상세 화면의 톱니바퀴를 누르거나 트레이 아이콘을 오른쪽 클릭하면 표시 방식, Claude·Codex 예약, Claude 이벤트 파일 경로, 로그인 시 실행 등을 설정할 수 있습니다. 작업 표시줄이 붐비면 설정에서 위젯을 끄고 알림 영역 아이콘으로 확인할 수 있습니다.

Claude Code 사용량은 로컬 CLI 캐시에서 읽습니다. 상태줄 입력도 반영하려면 Claude Code의 `statusLine` 명령에 실행 파일의 절대 경로와 `capture`를 지정하세요. 기존 상태줄 출력에 써야 할 JSON은 `forward`로 전달할 수 있습니다.

Windows 설정은 `%LOCALAPPDATA%\ai-usage-tray\config`에 저장됩니다.

## 메인 PC (GNOME) 설치

```bash
file="ai-usage-tray-linux-$(uname -m)"
curl -fL -o "$file" "https://github.com/moveju112/usage_widget_ver2/releases/latest/download/$file"
chmod u+x "$file"
"./$file" install
"./$file" start
```

`sudo` 없이 실행하세요. 처음 설치했다면 한 번 로그아웃했다가 다시 로그인하세요.

업데이트한 뒤에는 트레이 설정의 `트레이 다시 시작`을 누르면 다시 로그인하지 않아도 새 버전이 적용됩니다. 0.20.1 이하에서 올라올 때만 한 번 다시 로그인해야 합니다.

트레이 설정의 `패널 위치`에서 왼쪽 위나 오른쪽 위를 고를 수 있습니다.

Codex 7일 사용률이 양수에서 0%로 초기화되면 모델을 한 번 호출합니다. 매일 예약을 꺼도 동작하고, 트레이 설정에서 `Codex 주간 초기화 시 자동 깨우기`를 끌 수 있습니다.

깨우기 직전에도 7일 사용률이 0%이고 초기화 시각 차이가 15분 이내면 같은 기간으로 봅니다. 전송 전 통신 오류는 한 번 재시도합니다. 전송을 시작한 뒤에는 중복 호출을 막기 위해 재시도하지 않습니다.

초기화 감지, 재확인, 전송 시도와 결과는 각 사용자 기기에 `codex-weekly-wake-log.json`으로 기록합니다. 앱 시작 시와 실행 중 2분마다 7일이 지난 기록을 정리합니다. 시각은 Unix 초입니다.

- Windows에서는 `%LOCALAPPDATA%\ai-usage-tray\state\`에 저장합니다.
- Linux에서는 `$XDG_STATE_HOME/ai-usage-tray/`에 저장합니다. 기본 위치는 `~/.local/state/ai-usage-tray/`입니다.

## Windows·Linux·VM 사용량 허브

상시 켜져 있는 Windows 또는 Linux 기기를 허브로 쓸 수 있습니다. 트레이가 없는 VM도 참여할 수 있습니다. 허브 기기의 트레이는 따로 연결하지 않아도 자기 사용량을 허브에 함께 올리고, 트레이 설정에 `이 기기가 허브`로 표시됩니다. 허브는 Claude·Codex의 기간별 사용량과 모델별 한도를 보관합니다. 같은 계정의 값은 기간별로 최신 관측값을 사용합니다. 연결이 끊기면 트레이에서 마지막 동기화 값과 시간을 볼 수 있습니다.

**트레이 설정의 `허브 연결`에서 SSH 또는 HTTPS를 선택하세요.** 두 방식은 허브의 같은 OS 계정을 사용하면 동일한 사용량을 공유합니다.

| 방식 | 기기에 입력할 값 | 허브 준비 |
| --- | --- | --- |
| SSH | `tray@hub.example.com` 또는 SSH 설정의 호스트 별칭 | OpenSSH 서버, 허브 계정의 `PATH` 또는 GNOME 기본 설치 위치의 `ai-usage-tray` |
| HTTPS | `https://hub.example.com`, 초대 코드 | `hub-http` 실행, 도메인과 신뢰된 TLS 인증서가 있는 리버스 프록시 |

**SSH 연결** 전에 기존 SSH 로그인 키 또는 에이전트로 허브에 접속하고 호스트 키를 확인하세요. `연결`을 누르면 앱이 동기화 전용 키를 생성하고 허브에서 제한된 키로 등록합니다. Windows OpenSSH 허브는 기본 셸이 `cmd.exe`여야 합니다. 사용자 지정 `AuthorizedKeysFile`을 쓰는 허브는 아래 수동 등록을 사용하세요.

**HTTPS 연결**을 받으려면 허브 계정에서 `ai-usage-tray hub-http`를 계속 실행하세요. 기본 포트는 `127.0.0.1:8787`입니다. 같은 기기의 HTTPS 리버스 프록시를 이 주소로 연결하세요. [Caddy 설정 예시](https://caddyserver.com/docs/quick-starts/reverse-proxy#https-from-client-to-proxy)

허브 계정에서 `ai-usage-tray hub-invite`로 기기마다 새 코드를 발급해 입력하세요. 코드는 15분 동안 한 기기에 사용할 수 있습니다. 처음 연결할 때 바로 예약 실행을 맡길 기기에는 `hub-invite --runner`로 발급하세요. 허브에서 `hub-revoke DEVICE`로 등록된 HTTPS 기기의 접근을 해제할 수 있습니다. `DEVICE`는 `hub-setup` 결과의 기기 식별자입니다. Windows에서는 명령의 실행 파일 이름을 `ai-usage-tray.exe`로 바꾸세요.

### 예약 실행 기기

허브에 연결한 기기 중 **한 대만** 예약 호출과 Codex 주간 초기화 깨우기를 실행합니다. 처음 연결한 기기가 이 역할을 맡습니다. 다른 기기로 옮기려면 그 기기의 트레이 설정 `예약`에서 `이 기기에서 예약 실행`을 켜세요. 다음 동기화 때 허브가 역할을 옮기고, 나머지 기기의 예약 설정은 비활성화됩니다. 예약 시간과 자동 깨우기 설정은 실행 기기의 로컬 설정을 따릅니다. 실행 기기나 허브가 꺼져 있으면 자동 호출을 쉽니다. 트레이 없이 바꾸려면 `hub-runner on` 또는 `hub-runner off`를 실행하세요.

### 트레이 없이 연결하기

`hub-setup`은 표준 입력으로 연결 요청 JSON 한 줄을 받습니다. SSH는 `transport: "ssh"`, `address`를 사용하고, HTTPS는 `transport: "https"`, `address`, `code`를 사용합니다. 연결한 다음 `hub-watch`를 실행하세요.

### SSH 수동 등록

1. 각 기기에서 OpenSSH 클라이언트와 기기 전용 Ed25519 키를 준비하세요. 처음 연결할 때는 서버의 호스트 키를 확인해 `known_hosts`에 등록하세요. SSH 포트가 다르면 아래 주소 대신 SSH 설정의 호스트 별칭을 쓰세요.

   Linux

   ```bash
   ssh-keygen -t ed25519 -f ~/.ssh/usage-hub
   ./ai-usage-tray hub-connect tray@hub ~/.ssh/usage-hub > hub-pair.json
   ```

   Windows PowerShell

   ```powershell
   ssh-keygen -t ed25519 -f "$HOME\.ssh\usage-hub"
   .\ai-usage-tray.exe hub-connect tray@hub "$HOME\.ssh\usage-hub" | Set-Content -Encoding ascii hub-pair.json
   ```

   암호를 설정한 키는 트레이 세션에서 SSH 에이전트에 먼저 등록하세요.

2. `hub-pair.json`만 허브로 옮기세요. 서버에서 계속 사용할 경로에 실행 파일을 두고, 아래 명령이 출력하는 한 줄을 허브 SSH 계정의 `authorized_keys`에 추가하세요. Windows OpenSSH 허브는 기본 셸이 `cmd.exe`여야 합니다.

   ```bash
   ./ai-usage-tray hub-key < hub-pair.json
   ```

   ```cmd
   ai-usage-tray.exe hub-key < hub-pair.json
   ```

   처음부터 예약 실행을 맡길 기기는 `hub-key --runner`로 등록하세요. 등록 뒤에는 트레이 설정에서 옮길 수 있습니다.

3. 각 기기에서 `hub-sync`를 실행해 출력의 `hub.online`이 `true`인지 확인하고 트레이를 다시 시작하세요. 트레이가 없는 VM에서는 `hub-watch`를 실행해 계속 동기화합니다. 이후 트레이와 헤드리스 수집기는 30초 간격으로 허브에 연결합니다.

하나의 허브 SSH 계정은 Claude와 Codex 각각 한 계정을 공유합니다. 처음 동기화한 계정이 기준이 되므로 그 계정이 로그인된 기기를 먼저 연결하세요. Codex는 ChatGPT 사용자와 워크스페이스를 앱 서버에서 확인할 수 있는 CLI가 필요합니다. 다른 계정이 확인되면 그 사용량은 해당 기기에만 표시됩니다. 가입한 기기는 공유 그룹의 사용량을 볼 수 있으므로 신뢰하는 기기만 추가하세요. 기기 간 시계는 자동 동기화하고, 허브에는 사용량·시각·해시한 계정 식별자만 전송됩니다.

연결을 해제하려면 트레이 설정 `허브 연결`의 `연결 해제`를 누르거나 기기에서 `hub-disconnect`를 실행한 뒤 트레이를 다시 시작하고, 허브의 `authorized_keys`에서 그 기기의 키를 제거하세요. 해제한 기기는 기존 로컬 예약 설정을 다시 사용합니다.

## VM·서버 연결 (Sender)

다른 VM이나 서버에서 쓴 Claude 사용량을 메인 PC 패널에 보여줍니다. VM에는 GNOME이 필요 없습니다. VM은 Ubuntu 22.04 이상(glibc 2.35 이상)에서 실행됩니다.

**1. VM에서 실행합니다.** `user@main-pc`는 메인 PC의 SSH 계정과 주소로 바꾸세요.

```bash
ssh user@main-pc true   # 처음이면 호스트 키를 확인하고 수락하세요. 로그인 실패는 무시해도 됩니다
curl -fL -o ai-usage-tray "https://github.com/moveju112/usage_widget_ver2/releases/latest/download/ai-usage-tray-linux-$(uname -m)"
chmod u+x ai-usage-tray
install -d -m 700 ~/.ssh
ssh-keygen -t ed25519 -N '' -f ~/.ssh/ai-usage-tray
./ai-usage-tray sender-install user@main-pc ~/.ssh/ai-usage-tray > vm-pair.json
```

메인 PC의 SSH 포트가 22번이 아니면 VM의 `~/.ssh/config`에 별칭을 만들고, 위 명령의 `user@main-pc` 자리에 별칭(`main-pc`)을 넣으세요.

```
Host main-pc
    HostName 192.168.0.10
    User ubuntu
    Port 49222
```

**2. `vm-pair.json`을 메인 PC로 복사한 뒤 메인 PC에서 실행합니다.**

```bash
tray="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/ai-usage-tray@local/ai-usage-tray"
install -d -m 700 ~/.ssh
(umask 077; "$tray" receiver-key < vm-pair.json >> ~/.ssh/authorized_keys)
```

**3. VM에서 평소처럼 Claude Code를 사용합니다.** VM과 메인 PC의 시계가 맞아야 합니다.

연결을 끊으려면 VM에서 `./ai-usage-tray sender-uninstall`을 실행하고, 메인 PC의 `~/.ssh/authorized_keys`에서 `ai-usage-tray-sender`로 끝나는 해당 줄을 지우세요.

Windows를 송신기로 쓸 때는 OpenSSH 클라이언트와 전용 Ed25519 키를 준비하세요. PowerShell에서 `.\ai-usage-tray.exe sender-install user@main-pc "$HOME\.ssh\ai-usage-tray" | Set-Content -Encoding ascii vm-pair.json`을 실행합니다. Claude Code 상태줄에는 실행 파일의 절대 경로와 `sender capture`를 지정합니다. 기존 상태줄 명령에 JSON을 전달하려면 `sender forward`로 연결합니다. 송신 작업은 로그인 세션에서 백그라운드로 실행됩니다. 해제할 때는 `sender-uninstall`을 실행하고 상태줄 명령을 원래대로 복원합니다.

Windows를 메인 PC로 쓸 때는 기본 셸이 `cmd.exe`인 OpenSSH 서버를 앱을 실행하는 계정에 준비하세요. `cmd.exe`에서 `ai-usage-tray.exe receiver-key < vm-pair.json > vm-key.txt`를 실행하고 `vm-key.txt`의 한 줄을 그 계정의 `authorized_keys`에 추가합니다. [Windows OpenSSH 키 파일 위치](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh-server-configuration#authorizedkeysfile)

## 참고: 별도 코딩 에이전트를 쓰는 경우 (claude.json)

> 이 절은 Claude Code 터미널 대신 별도 코딩 에이전트나 도구를 사용하는 분을 위한 참고사항입니다. Claude Code만 사용한다면 건너뛰어도 됩니다.

그 에이전트·도구가 Claude 사용량을 파일로 남기게 하면 패널에 표시할 수 있습니다.

1. 사용하는 에이전트·도구가 Claude에서 한도 정보를 받을 때마다 아래 형식의 `claude.json`을 기록하게 합니다.
2. **트레이 설정 → Claude 사용량 → 이벤트 파일 또는 폴더 경로**에 그 파일이나 폴더 경로를 넣고 적용합니다.

```json
{
  "version": 1,
  "account": "<계정 해시>",
  "windows": {
    "five_hour": {"used_percent": 12.5, "resets_at": 1911938400, "received_at": 1911930000},
    "seven_day": {"used_percent": 40, "resets_at": 1912400000, "received_at": 1911930000}
  }
}
```

| 항목 | 넣을 값 |
|---|---|
| `windows` | 5시간은 `five_hour`, 7일은 `seven_day`. 실제로 받은 기간만 넣습니다 |
| `used_percent` | 사용률 0~100 |
| `resets_at` | 초기화 시각(Unix 초). 모르면 `null` |
| `received_at` | 그 값을 실제로 받은 시각(Unix 초). 새 값을 받지 않았으면 바꾸지 않습니다 |
| `account` | 아래 명령으로 구한 값. 이 PC에 로그인된 Claude 계정과 다르면 무시됩니다 |

```bash
python3 -c 'import json,hashlib,os; u=json.load(open(os.path.expanduser("~/.claude.json")))["oauthAccount"]["accountUuid"]; print(hashlib.sha256(("claude-account-v1/"+u).encode()).hexdigest())'
```

파일은 임시 파일에 쓴 뒤 같은 폴더에서 이름을 바꾸는 방식으로 교체하고, 16KB를 넘기지 않아야 합니다. 에이전트에게는 이 절을 그대로 전달하면 됩니다.

## 업데이트와 제거

Windows와 GNOME은 기본으로 30분마다 GitHub 안정 릴리스를 확인합니다. 새 버전은 SHA-256 검증 후 설치하고 예약 호출 중이면 완료 뒤 다시 시작합니다. 트레이의 `자동 업데이트`를 끄거나 `프로그램 업데이트`로 직접 확인할 수 있습니다.

저장소 주소가 바뀌어 `v0.23.1` 이하에서는 최신 실행 파일을 한 번 직접 내려받아야 합니다. Windows는 기존 실행 파일과 같은 경로에 교체하고, GNOME은 위 설치 절차의 `install`을 실행한 뒤 트레이 설정에서 다시 시작하세요.

```bash
tray="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/ai-usage-tray@local/ai-usage-tray"
"$tray" update      # 기본은 30분마다 자동 업데이트됩니다
"$tray" uninstall
```

GNOME 확장 앱의 제거 버튼은 사용하지 마세요. Claude 상태줄 설정이 복원되지 않습니다.
