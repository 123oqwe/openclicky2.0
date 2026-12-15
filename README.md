# OpenClicky 2.0

An AI buddy that lives on your computer. Hold a key, ask a question out loud, and it looks
at your screen, answers out loud, and draws an arrow or a circle on the exact thing it is
talking about. It also dictates, and runs background tasks.

macOS · Windows · Linux

## Install

macOS and Linux, one line:

```bash
curl -fsSL https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.sh | sh
```

Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/123oqwe/openclicky2.0/main/scripts/install.ps1 | iex
```

The installer reads the latest GitHub release, even when the script comes from
`main`. Set `VERSION` to a release tag to pin both downloads. The CLI goes in
`~/.local/bin` by default. Use the full path printed by the installer if
`openclicky` is not on your PATH. `PREFIX` changes the CLI destination.

The v2.2.0 downloads target Apple Silicon, x64 Windows and x86_64 Linux.
The installer checks SHA-256 against the release manifest. The manifest is
unsigned and the macOS app is ad-hoc signed without notarization. Linux
needs the CLI libraries and, separately, WebKitGTK for the window.
`openclicky doctor` reports missing desktop libraries.

## First question with your own API key

1. **Choose the provider first.** The default is OpenAI. For another
   OpenAI-compatible endpoint on v2.2.0, use the fresh setup below to set the
   address before entering a key. Confirm the destination before fetching
   models. Choose a chat model that accepts images and streams replies. Save.
   On a fresh Linux install, a valid key can still produce `E_KEY_NOT_STORED`.
   To finish, choose **Store it in the encrypted file**. Anyone who can read
   that file has the material needed to recover the key.
2. **Try text first.** Hide sensitive content on **every display**. With
   screen recording permission, both typed and spoken questions can send an
   image of each display to the provider and incur charges. Ask “Which button
   should I click?” in the window or run
   `openclicky ask --text "Which button should I click?"`.
3. **Try voice.** Give OpenClicky microphone and screen recording access.
   Hold `Ctrl+Alt+Space`, speak and release. `Ctrl+Alt+O` recalls the window.
   Voice needs an audio transcription endpoint that accepts the same key.
   Listing a model alone does not establish image, streaming, transcription
   or tool support.

### Fresh setup for a custom endpoint

Use this sequence only with no existing key or configuration. Quit the app
from its tray menu first. Closing the window only hides it. To skip the
initial launch on macOS or Linux, end the install command with
`| NO_LAUNCH=1 sh`. In Windows PowerShell, set `$env:NO_LAUNCH = '1'`
before the install command and run `Remove-Item Env:NO_LAUNCH` afterwards.

Replace both placeholders with the model ID and the trusted API base URL,
including its version path. Use HTTPS for remote providers.

```sh
openclicky model use "<vision-model-id>" --base-url "https://example.com/v1"
openclicky doctor
```

Check the saved address in the config file printed by `doctor`. For CLI-only
setup, skip the window and continue below. Otherwise, reopen with
`openclicky app`. On macOS with a custom `APPS_DIR`, use the `open` command
printed by the installer instead. Confirm the address in the window before
entering the key in the masked field. Stop if the address changes.

### CLI-only setup

On a fresh install with the default OpenAI endpoint, first run
`openclicky model use "<vision-model-id>"` with your model ID. For a custom
endpoint, use the command with `--base-url` above. Check the address before
entering a key.

On macOS and Windows, run `openclicky set-key`. On a fresh Linux install,
saving a key requires file storage. If you accept that, run
`openclicky set-key --remember-file`. The command reads standard input until
EOF. Terminal input can echo. Keep keys out of shell commands and logs.
Relaunch the app after CLI changes.

`openclicky doctor` is offline. `openclicky doctor --online` contacts the
provider and may cost money. See [compatible endpoints](docs/07-compatible-endpoints.md)
for the API routes and speech settings.

### Reply to a waiting task

Run `openclicky tasks` to find the task ID. Replace `TASK_ID` in
`openclicky tasks --review TASK_ID` to see the pending call or question
and its `--step` together. For a question at step 3, for example, run
`openclicky answer TASK_ID "notes.txt" --step 3`. Use the
same flag with `approve` or `deny`. Update older scripts to pass the step
you reviewed. If the task has moved on, review the new request first.

A scheduled task continues on the next desktop or daemon tick after an
approval or answer, subject to the usage budget. Denying pauses that run.

### 首次使用排查

- `openclicky app` 提示找不到桌面端时，先看安装输出。只装好 CLI 也能跑 `doctor`。
- `openclicky model list` 列出服务商返回的模型。选择支持图片输入的聊天模型。模型列表里也可能有嵌入或音频模型。
- 如果缺少屏幕录制权限，在 macOS 的系统设置 → 隐私与安全性里授权提问的程序，重新打开后再试。听写、注入按键另需辅助功能权限。
- 能打字提问但语音失败时，检查麦克风和屏幕录制权限、转写接口和模型。用 `openclicky usage` 查看已记录的用量。

## Build from source (optional)

### Requirements

- **Rust 1.95.0**。`rust-toolchain.toml` 已锁定版本，装了 [rustup](https://rustup.rs) 就会自动用对。
- **macOS**：`xcode-select --install`。
- **Linux**：`bash scripts/linux-deps.sh build`。系统依赖只有这一份清单，CI 也调它。
- **Windows**：MSVC 生成工具（Visual Studio Build Tools 的 "Desktop development with C++"）。WebView2 在 Windows 11 自带。
- **系统权限**（只影响提问与操作，不影响编译）：
  - 看屏和语音提问需要屏幕录制权限。未授权时，文字提问仍可只发文本。
  - 辅助功能：听写与工具要注入按键，必须给。

### Build and run

三个平台同一套命令，只有最后一步的路径不同：

```bash
git clone https://github.com/123oqwe/openclicky2.0.git && cd openclicky2.0
cargo build --release
./target/release/openclicky doctor          # 先确认环境看对了
```

起界面：

```bash
cargo run -p openclicky-desktop --release   # macOS / Linux
.\target\release\openclicky-desktop.exe     # Windows，先跑上面那条 cargo build --release
```

`doctor` 正常时大致这样，其中 `commit` 是你的构建：

```text
openclicky 2.0.0 (macos) commit 53af262aaab1
desktop libs: skipped, this check reads the Linux loader's cache
config: /Users/you/Library/Application Support/openclicky/config.toml
data:   /Users/you/Library/Application Support/openclicky
config: 还没有选择模型（Settings → 模型）
api key: missing
key store: system keychain
screen recording: ok
accessibility:    ok
displays: 1
  screen0 3024x1964 @ 2.00 origin (0,0) primary
```

源码构建后，按上文首次配置步骤操作。把 `openclicky` 换成 `./target/release/openclicky`。在 Windows 上使用 `.\target\release\openclicky.exe`。

## Data and limits

**数据在哪**

| 内容 | macOS | Linux | Windows |
|---|---|---|---|
| 配置 | `~/Library/Application Support/openclicky/` | `~/.config/openclicky/` | `%APPDATA%\openclicky\` |
| 数据 | `~/Library/Application Support/openclicky/` | `~/.local/share/openclicky/` | 以 `openclicky doctor` 输出的 `data` 路径为准 |

**怎么删干净**

```bash
openclicky delete --yes
```

八步逐项打印，失败会写成 `FAIL` 而不是假装成功：

```text
ok   1/8 sqlite rows and handle
ok   2/8 memory files
…
ok   8/8 keychain entries
out of scope: 系统级备份（Time Machine / Windows 备份）
out of scope: 磁盘上已释放区块的残留
```

**能不能用别家端点**

`provider.base_url` 可指向受信任的兼容端点。聊天、图像、语音和工具调用各有独立要求，详见[兼容端点说明](docs/07-compatible-endpoints.md)。

**现在不支持什么**

- **Linux 只有 x86_64 构建。** 发布产物是 `_amd64.deb`，没有 arm64 版本，所以 ARM 机器（多数 ARM 服务器、Snapdragon 笔记本、树莓派）装不了桌面端；CLI 同样是 x86_64 构建。
- macOS 安装包尚未公证。下载前请确认来源。
- 没有自动更新，也没有更新包验签。
- 任务卡住时没有实时看门狗：启动时会把心跳过期的 `running` 任务停掉，但应用运行期间卡死的那一条要等下次启动才被回收。
- 部分请求会在限流、服务不可用、超时或网络故障时重试。鉴权失败时请先检查地址和密钥。
- 授予屏幕录制权限后，打字或语音提问都可能向模型发送所有显示器的画面。提问前请在每一块屏幕上隐藏敏感内容。
- Wayland 下不注入按键，需要切 X11。
- 提问截图在内存中处理。服务商的数据保留规则由服务商决定。`selftest --out` 会把截图写到指定路径。
- 记忆只记你明说的：`openclicky remember "说话短一点"`，`openclicky memory` 查看，`openclicky forget 关键词` 删除。它不会自己从对话里学。

## License

见 `LICENSE`。
