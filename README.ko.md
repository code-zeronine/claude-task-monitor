# claude-task-monitor

[English](README.md) | **한국어**

Claude Code의 `/tasks` 백그라운드 작업(Agent, Background Bash)을 **외부 터미널에서 실시간으로** 보여주는 경량 Rust TUI입니다.
Herdr 같은 터미널 멀티플렉서의 좁은 패널에 띄워 두고 쓰는 것을 전제로 합니다.

- Claude Code 설정 변경, Hook 설치, 외부 API 호출, 추가 AI 토큰 사용이 **없습니다**.
- 로그(JSONL)와 출력 파일은 **읽기 전용**으로만 엽니다.
- 비동기 런타임 없이 `notify`(inotify) + 단일 이벤트 루프로 동작합니다.

## 설치

Rust(edition 2024, rustc 1.85 이상)가 필요합니다.

```sh
git clone <repo> claude-task-monitor
cd claude-task-monitor
cargo install --path .        # ~/.cargo/bin/claude-task-monitor
# 또는
cargo build --release         # target/release/claude-task-monitor
```

## 실행

```sh
claude-task-monitor                 # 최근 24시간 Task를 불러온 뒤 실시간 감시
claude-task-monitor --since 2       # 최근 2시간만
claude-task-monitor --once          # TUI 없이 현재 목록을 표로 출력하고 종료
```

### 옵션

| 옵션 | 기본값 | 설명 |
|---|---|---|
| `-c, --config-dir <DIR>` | `$CLAUDE_CONFIG_DIR` 또는 `~/.claude` | Claude 설정 디렉터리. `<DIR>/projects/**/*.jsonl`을 읽음 |
| `-t, --tmp-dir <DIR>` | `/tmp/claude-<uid>` | Task 출력 파일 루트(`**/tasks/*.output`) |
| `-s, --since <HOURS>` | `24` | 초기 조회 범위. 이보다 오래된 이벤트/파일은 무시 |
| `--tick-ms <MS>` | `250` | 화면 갱신 주기 |
| `--rescan-secs <S>` | `5` | 파일 재탐색 주기(새 파일 등록, 감시 누락 보정) |
| `--max-finished <N>` | `100` | 메모리에 보관하는 종료 Task 최대 수 |
| `--stale-mins <M>` | `60` | 종료 알림 없이 이 시간 동안 활동이 없으면 Unknown |
| `--keep-mins <M>` | `5` | 종료(또는 Unknown) 후 이 시간이 지난 Task는 목록·카운터에서 제외. 실행 중 Task는 유지. `0`이면 제한 없음 |
| `--ascii` | | `●`/`■`/`─` 대신 ASCII 기호(`*`, `#`, `-` 등) 사용 |
| `--once` | | 스냅샷 출력 후 종료(스크립트/디버깅용) |
| `-h, --help` / `-V, --version` | | 도움말 / 버전 |

## 화면

```
 CLAUDE TASK MONITOR                                     ● LIVE
 ALL PROJECTS · AUTO REFRESH                            4 files
────────────────────────────────────────────────────────────────
 RUN          DONE         FAIL        STOP         UNK
 1            5            1           1            1
────────────────────────────────────────────────────────────────
 ● RUN  BASH   demo                                       00:10
 개발 서버 실행
 ✓ DONE AGENT  demo                                       09:56
 로그 구조 분석
 ✗ FAIL BASH   demo                                       03:53
 npm test
────────────────────────────────────────────────────────────────
 SELECTED TASK
 Project: demo
 Model: -
 ID: blive0001 · session 22222222
 Output: ready on http://localhost:3000
────────────────────────────────────────────────────────────────
 ↑↓ Select | a Active | p Project | t Type
 Tab Session | Enter Detail | r Refresh | q Quit
```

- **헤더**: 제목과 감시 상태(`● LIVE` = inotify 감시, `● POLL` = 재탐색만, `● ERR` = 오류. 오류 내용은 하단에 표시).
  부제는 현재 범위·필터(`PROJECT x · SESSION 1e461d7d · ACTIVE · BASH`)를 보여줍니다.
- **카운터**: RUN/DONE/FAIL/STOP은 항상, KILL/UNK는 1개 이상일 때만 표시합니다.
  프로젝트·세션 범위 안의 Task를 세며, 실행 중(`a`)·종류(`t`) 필터는 카운터에 영향을 주지 않습니다.
- **목록**: Task마다 2줄(상태·종류·프로젝트·경과 / 설명). 프로젝트를 고르면(`p`) 프로젝트 이름은 생략합니다.
  경과는 `MM:SS`, 1시간 이상은 `H:MM:SS`, 하루 이상은 `1d03h`이며, 종료된 Task는 실행 시간입니다.
- **선택한 Task**: 프로젝트, 모델, Task ID·세션, 마지막 줄은 종료 요약(summary) → Bash 출력 파일의 마지막 줄 → 상태 설명 순으로 표시합니다.
- **높이에 따른 단계**
  - 30줄 이상: 위 화면 전체
  - 16–29줄: 카운터 1줄, 키 안내 1줄. 선택한 Task 패널은 24줄 이상일 때만
  - 16줄 미만: 제목과 카운터를 1줄로 합치고, Task도 1줄씩 표시
- 너비가 40열 미만이면 카운터를 1줄로, 종류를 1글자(`A`/`B`)로 줄입니다.
- 한글 등 전각 문자는 표시 너비(`unicode-width`) 기준으로 자르고 `…`을 붙입니다.
- `●`·`■`·`─`는 East Asian Ambiguous 문자라 CJK 설정 터미널에서 2칸으로 그려질 수 있습니다. 줄이 어긋나면 `--ascii`를 쓰세요.
- 상세 보기(Enter): 상태와 판정 사유, 세션/프로젝트/작업 경로, 모델, 시작·종료 시각, ToolUse ID, 출력 파일 경로(존재 여부),
  설명, 명령, 알림 요약(summary), Agent 결과(result), Bash 출력 파일 마지막 30줄.
  목록 영역이 12줄 이상이면 목록과 분할하고, 작으면 전체 화면으로 표시합니다.

## 단축키

| 키 | 동작 |
|---|---|
| `↑` / `↓` (`k` / `j`) | Task 선택. 기본적으로 선택은 맨 위(최신) Task를 따라가고, 다른 Task를 고르면 그 Task에 고정됩니다 |
| `Home` / `End` (`g` / `G`) | 처음 / 마지막. 맨 위로 돌아가면(필터 변경 포함) 다시 최신 Task를 따라감 |
| `a` | 실행 중 Task만 보기 토글 |
| `p` / `P` | 프로젝트 범위 순환: 전체 → 프로젝트(이름순) → 전체. 바꾸면 세션 범위는 초기화 |
| `Tab` / `Shift+Tab` | 세션 범위 순환: 전체 → 세션(최근 시작 순) → 전체. 프로젝트 범위 안의 세션만 |
| `t` | 종류 필터: 전체 → Agent → Bash |
| `Enter` | 상세 정보 열기/닫기 |
| `Esc` | 상세 정보 닫기. 상세 화면이 아니면 모든 필터 해제 |
| `PgUp` / `PgDn` | 상세 정보 스크롤 |
| `r` | 새로 고침(파일 재탐색 + 크기 변화 점검) |
| `q`, `Ctrl+C` | 종료 |

## 상태 판정 기준

### 데이터 소스

- `${CLAUDE_CONFIG_DIR:-~/.claude}/projects/<프로젝트>/<세션>.jsonl`
- `.../<세션>/subagents/agent-*.jsonl` (서브에이전트가 띄운 백그라운드 Bash)
- `/tmp/claude-<uid>/<프로젝트>/<세션>/tasks/<task-id>.output` (존재 여부·수정 시각·끝부분만 읽음)

### 시작

| 종류 | 조건 | 수집 |
|---|---|---|
| Agent | `toolUseResult.agentId` 존재, `status == "async_launched"`, `isAsync == true` | description, resolvedModel, outputFile |
| Bash | `toolUseResult.backgroundTaskId` 존재 | backgroundCwdHint, 같은 `tool_use_id`의 assistant `Bash` 호출(command, description) |

| Agent(조기 감지) | `subagents/agent-<id>.meta.json`의 `requestShape == "background"` + 전사 파일 | description, agentType, model 별칭, toolUseId, 첫 레코드 시각·cwd |
| Bash(조기 감지) | `tasks/b<id>.output` 파일이 있고 생성 후 3초 이상 지남(1초마다 탐색) | 파일 생성 시각(=시작 시각), 세션 cwd의 프로젝트 이름 |

Claude Code의 REPL(코드 모드) 세션에서는 `isVirtual`/`turnCompanion` 레코드가 **eval(turn) 종료 시점**에야 기록되므로,
eval이 실행되는 동안에는 `async_launched` 결과가 세션 파일에 없습니다. 그래서 Agent는 시작 즉시 생기는
`meta.json`과 전사 파일로 먼저 Task를 만들고, 나중에 기록되는 `async_launched`·종료 알림과 `toolUseId`로 병합합니다
(모델은 이후 `resolvedModel`로 갱신). 포그라운드(동기) Agent의 전사 파일은 Task로 보지 않습니다.
또한 REPL 모드 레코드는 **turn 종료 시각**으로 찍히므로,
`async_launched` 결과가 완료 알림보다 늦게 찍히기도 합니다. 그래서 Agent 시작 시각은
`subagents/agent-<agentId>.jsonl` 전사 파일의 첫 레코드 시각을 우선 사용하고, 전사 파일의 마지막 레코드 시각을 Agent 활동으로 봅니다.
모델은 호출 인자의 별칭(`sonnet`)보다 `resolvedModel`을 우선합니다.

### 종료

`<task-notification>` 블록의 `task-id`, `tool-use-id`, `output-file`, `status`, `summary`, `result`를 읽습니다.

| status | 상태 |
|---|---|
| `completed` | Completed |
| `failed` | Failed |
| `killed` | Killed |
| 그 외 | Unknown(종료됨) |

`toolUseResult.task_id` + `message`가 `Successfully stopped task`로 시작하는 TaskStop 결과는 **Stopped**이며,
뒤따르는 `killed` 알림보다 우선합니다.

알림은 다음 위치에서만 읽습니다(실제 로그에서 같은 알림이 여러 번 기록됨):
`queue-operation`(`operation == "enqueue"`)의 `content`, `attachment.prompt`, `user` 메시지의 문자열 `content`.
`api-request-blob`, assistant 본문, tool_result 안에 인용된 알림 텍스트는 무시합니다.

### 병합 규칙

- 고유 키는 **(Session ID, Task ID)** 입니다. 세션은 `output-file`/`outputFile` 경로의 `<세션>/tasks/` 부분 →
  레코드의 `session_id` → `sessionId` → 파일명 순으로 결정합니다.
  (resume된 세션 파일은 과거 기록을 복사하면서 `sessionId`만 새 값으로 바꾸므로 원래 세션 기준으로 중복을 제거합니다.)
- 시작·종료는 **ToolUse ID**로 먼저 연결하고, 없으면 같은 Task ID를 가진 유일한 Task와 병합합니다.
- 종료 알림을 시작보다 먼저 읽어도 이후 시작 정보와 병합합니다.
- 중복 알림은 **가장 이른 종료 시각과 그 상태**를 유지합니다(재알림이 최초 종료를 덮지 않음).
- 알림 본문은 유효한 XML로 가정하지 않습니다. 닫는 태그 누락, 본문 속 태그·`&`, 이스케이프된 엔티티(`&gt;` 등)를 허용합니다.

### 종료 알림이 없는 Task

과거의 시작 기록만으로 Running을 확정하지 않습니다. 아래 활동 증거가 있을 때만 **Running**입니다.

- 마지막 활동 = max(시작 시각, 해당 세션 JSONL의 최신 레코드 timestamp, 출력 파일 수정 시각, Agent 전사 파일 최신 레코드 timestamp)
- `now - 마지막 활동 <= --stale-mins` 이면 Running, 아니면 **Unknown**(최근 활동 없음)
- Agent처럼 로그에 출력 파일 경로가 직접 기록된 경우, 시작 후 30초가 지났는데 파일이 없으면 Unknown(출력 파일 없음)
- 출력 파일이 없거나 접근할 수 없어도 오류 없이 동작합니다.

## 성능

- `notify`(inotify) 재귀 감시로 변경된 JSONL만 처리하고, 5초마다 재탐색으로 누락을 보정합니다.
- 파일별 **byte offset**부터 새로 추가된 부분만 읽습니다. 줄바꿈 없는 마지막 조각은 보관했다가 다음 읽기에서 이어 붙입니다.
  파일이 줄어들거나 교체(inode 변경)되면 처음부터 다시 읽습니다.
- 관련 표식(`backgroundTaskId`, `async_launched`, `<task-notification>` 등)이 없는 라인은 JSON 파싱 없이 건너뜁니다.
- 종료 Task는 종료 후 `--keep-mins`(기본 5분)가 지나면 제거하고, 그 안에서도 최대 `--max-finished`개만 보관합니다.

## 개발

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

| 모듈 | 역할 |
|---|---|
| `src/notification.rs` | `<task-notification>` 관대한 파서, 엔티티 해제 |
| `src/parser.rs` | JSONL 레코드 → 시작/종료/호출 이벤트 |
| `src/state.rs` | 이벤트 병합, 중복 제거, 생존 판정, 보관 한도 |
| `src/tailer.rs` | byte offset 증분 리더(불완전 라인 보관) |
| `src/watcher.rs` | 파일 탐색, notify 감시, 증분 처리 |
| `src/app.rs`, `src/ui.rs`, `src/text.rs` | TUI 상태, 렌더링, Unicode 너비 처리 |

`tests/fixtures/`는 실제 로그 구조를 본뜬 **익명화 데이터**입니다(경로·프롬프트·명령은 가상 값).

## 알려진 제한사항

- 로그 형식은 Claude Code 내부 구현이며 공식 스펙이 아닙니다. 버전에 따라 필드가 바뀌면 판정이 달라질 수 있습니다
  (2.1.x 로그 기준으로 검증).
- 종료 알림은 Claude Code가 세션에 알림을 기록해야 보입니다. 세션이 종료된 상태에서 끝난 Task, 또는 Claude Code가 강제 종료되어
  알림이 남지 않은 Task는 `--stale-mins` 이후 **Unknown**으로 표시됩니다.
- 활동이 없는 세션에서 출력 없이 오래 실행되는 Bash는 `--stale-mins` 이후 Unknown이 될 수 있습니다. 필요하면 값을 늘리세요.
- 같은 Agent가 재개(resume)되어 다시 알림을 보내도 **최초 종료**만 반영합니다.
- Bash 출력 파일 경로는 `<tmp-dir>/<프로젝트>/<세션>/tasks/<id>.output` 규칙으로 추정합니다. Claude Code가 다른 임시 디렉터리를
  쓰면 `--tmp-dir`로 지정해야 출력 미리보기와 출력 기반 활동 판정이 동작합니다.
- REPL 모드 세션의 Background Bash는 시작 레코드(`backgroundTaskId`)가 해당 eval이 끝나야 기록되므로, 그 전까지는
  `tasks/<id>.output` 파일만으로 **임시 Task**(`(백그라운드 명령 · 로그 기록 대기)`)를 만들어 Running으로 보여 줍니다.
  로그가 기록되면 실제 명령·설명으로 바뀌고, 시작 시각은 출력 파일 생성 시각을 유지합니다.
  포그라운드 명령도 실행 중에는 출력 파일을 만들므로 생성 후 3초 미만인 파일은 무시하고, 로그 기록 없이 출력 파일이 삭제되면
  (포그라운드 명령 종료) 임시 Task를 목록에서 지웁니다. 따라서 3초 넘게 걸리는 포그라운드 명령은 끝날 때까지 잠깐 보일 수 있습니다.
  시작 기록이 종료보다 늦으면 경과 시간은 `-`로 표시합니다.
- `api-request-blob`, `poll_events` 기반 정보는 사용하지 않습니다.
- 종료 Task가 보관 시간(`--keep-mins`)이나 보관 한도(`--max-finished`)로 제거되면, 이후 같은 Task의 중복 알림도 무시합니다.
- 패닉/에러/`q`/`Ctrl+C` 종료 시 터미널을 복구합니다. `SIGKILL` 등으로 강제 종료되면 `reset`이 필요할 수 있습니다.
- Linux(WSL2 포함) 기준으로 작성했습니다(`/tmp/claude-<uid>`, inode 검사).
