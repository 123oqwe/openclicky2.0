# 05 部署方案（macOS / Windows / Linux）

| 项 | 值 |
|---|---|
| 编号 | OC2-DEPLOY |
| 版本 | 1.0（2026-11-23） |
| 适用 | v2.0.0 起 |
| 依据 | tech-prd §16/§17、ADR-0011、`06-acceptance.md` |
| 状态 | 构建与安装步骤可执行；Tauri 桌面外壳落地后补齐图形安装包（见 §7） |

本文件是**发布清单**，不是介绍。每一步都应能在目标机器上照做；做不到就是缺陷。

---

## 1. 产物矩阵

| 平台 | 产物 | 谁产出 | 现状 |
|---|---|---|---|
| macOS 14.2+（arm64；Intel 需 universal 构建，尚未产出） | CLI 可执行文件 + `OpenClicky.app` / `.dmg` | CI `release.yml`（desktop job） | 本机已产出 `.app`（6.95MiB）；`.dmg` 与 universal 未验证 |
| Windows 10 1809+ / 11（x64，**需 WebView2 运行时**） | CLI `.exe` + NSIS 安装器 | CI `release.yml`（desktop job） | CLI 可构建；NSIS 未运行 |
| Linux x86_64（X11；CLI 与窗口的 glibc 上限都是 2.36，见 §5.1.1） | CLI（`build-linux` job）+ `.deb`（`desktop-linux` job） | CI `release.yml` | 两者都在 bookworm 里构建，都带 2.36 断言；`smoke` 对 `.deb` 装出的二进制再断言一次 |

版本号规则：`vMAJOR.MINOR.PATCH`；tag 即发布触发条件，`main` 合并不等于发布。

---

## 2. 通用：配置与数据位置

| 内容 | macOS | Windows | Linux |
|---|---|---|---|
| 配置 | `~/Library/Application Support/openclicky/config/config.toml` | `%APPDATA%\openclicky\config\config.toml` | `~/.config/openclicky/config/config.toml` |
| 数据（DB/记忆/工作区/日志） | `~/Library/Application Support/openclicky/data/` | `%APPDATA%\openclicky\data\` | `~/.local/share/openclicky/data/` |
| 密钥 | 系统钥匙串（service `openclicky`） | 凭据管理器 | 无钥匙串时：`data/secrets.enc`（AES-256-GCM，0600，`doctor` 会标注 degraded） |

隔离运行（测试、多账户）：`openclicky --data-dir /tmp/oc2 doctor`。

---

## 2.1 平台前置条件（安装前就要满足）

| 平台 | 前置 | 不满足会怎样 |
|---|---|---|
| macOS | 14.2+；首次运行需给屏幕录制 / 辅助功能 / 麦克风权限 | 缺屏幕录制：只能无图回答；缺辅助功能：热键与注入失效 |
| macOS 15+ | 系统会周期性重新询问屏幕录制授权 | 表现为"权限自己丢了"，重开开关即可 |
| Windows | WebView2 运行时（Win11 自带；Win10 可能需单独安装） | 窗口白屏或不启动 |
| Linux | X11 会话（Wayland 仅能问答，不能注入/指点） | 听写与"指给你看"不可用 |
| Linux | glibc ≥ 2.36（Debian 12，断言只覆盖 CLI 二进制；Ubuntu 22.04 是 2.35，未实测，见 §5.1.1） | 加载器报 `version `GLIBC_2.x' not found`，进程起不来 |

## 3. macOS

### 3.1 安装
1. 下载产物（`openclicky` 或 `.dmg`）。
2. CLI：`chmod +x openclicky && sudo mv openclicky /usr/local/bin/`。
3. `.dmg`：拖入 `Applications`。
4. 首次启动：未签名/未公证时系统会拦截。两种放行方式：
   - 右键 → 打开 → 再点"打开"；
   - 或 `xattr -dr com.apple.quarantine /Applications/OpenClicky.app`。
5. `openclicky doctor` 应显示 `screen recording: ok`、`accessibility: ok`。

### 3.2 权限（TCC，缺一不可）
| 权限 | 在哪开 | 不给会怎样 |
|---|---|---|
| 屏幕录制 | 系统设置 → 隐私与安全性 → 屏幕录制 | 无法截图，问答只能无图回答 |
| 辅助功能 | 同页 → 辅助功能 | 全局热键、听写注入、点击检测失效 |
| 麦克风 | 同页 → 麦克风 | 按住说话无音频 |

改完权限必须**重启应用**（TCC 缓存）。`doctor` 会给出具体缺哪项。

### 3.3 签名与公证（可选升级路径）
CI 预留：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`、`APPLE_ID`、`APPLE_TEAM_ID`、`APPLE_APP_SPECIFIC_PASSWORD`。
配齐后走 `codesign --deep --options runtime` + `xcrun notarytool submit --wait` + `xcrun stapler staple`。未配齐时按 3.1 的放行步骤，文档与 Release 说明必须写清。

### 3.4 升级 / 回滚 / 卸载
- 升级：替换二进制或 `.app`；升级前应用会把运行中任务落检查点并标 `Paused(upgrade)`。
- 回滚：下载上一个 Release 覆盖安装；数据库 `user_version` 更高时只读打开并提示（SDD A-20）。
- 卸载：删除 `.app`/二进制；数据不自动删除。彻底清除 = 删除 §2 的配置与数据目录 + 钥匙串项 `openclicky`。

### 3.5 故障排查
| 现象 | 原因 | 处理 |
|---|---|---|
| `doctor` 报 `E_PERM` | TCC 未授权或未重启 | 按 3.2 开启并重启 |
| 截图全黑 | 屏幕录制权限被系统更新重置 | 关闭再打开该开关，重启 |
| 热键无反应 | 与其他应用冲突 | `Settings → Shortcuts` 改键；`doctor` 打印当前绑定 |
| 注入到终端无效 | 未给辅助功能 | 同 3.2；终端目标只注入单行是设计行为 |

---

## 4. Windows

### 4.1 安装
1. 运行 `openclicky.exe`（或后续 `OpenClicky-Setup.exe` / `.msi`）。
2. 若出现"Windows 已保护你的电脑"：`More info` → `Run anyway`（未签名产物的预期行为）。
3. `openclicky doctor` 应显示 `screen recording: ok`（Windows 无 TCC，恒为 ok）。

### 4.2 权限与默认键
- 无系统级权限弹窗；麦克风由"设置 → 隐私 → 麦克风"控制。
- **没有 Fn 键**：桌面壳统一使用 **Ctrl+Alt+Space**（ADR-0014/0015 Q14）；听写键在壳内尚未接线。改键需要壳读配置，当前不支持。
- 全局热键与注入不需要管理员权限；若公司策略禁止，`doctor` 会报明确错误而不是静默失败。

### 4.3 升级 / 回滚 / 卸载
- 升级：运行新安装器覆盖；或替换 exe。
- 回滚：重新安装上一版；数据兼容同 3.4。
- 卸载：设置 → 应用 → 卸载；数据需手动删除 §2 路径。注册表只在安装器创建卸载项，不写业务数据。

### 4.4 故障排查
| 现象 | 原因 | 处理 |
|---|---|---|
| SmartScreen 拦截 | 未签名 | More info → Run anyway；发布说明需标注 |
| 热键被输入法占用 | IME 全局键 | 改键 |
| 注入中文失败 | 目标应用禁用粘贴 | 已自动回退剪贴板，粘贴后还原原剪贴板 |
| 双击热键无反应 | 设置里键位冲突 | `doctor` 打印绑定与冲突 |

---

## 5. Linux

### 5.1 安装
```bash
# .deb（不再提供 AppImage）
sudo apt install ./OpenClicky_2.2.0_amd64.deb
# apt，不是 dpkg -i：后者不解析 Depends，干净机器上只会报一串缺库

# 不想装进系统也可以解包，但解包不装任何依赖。
# 窗口链接的运行时包（Debian 12 名字）：
sudo apt install -y libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0 libsoup-3.0-0 libgtk-3-0
dpkg-deb -x OpenClicky_2.2.0_amd64.deb /tmp/oc
/tmp/oc/usr/bin/openclicky-desktop

# deb
sudo dpkg -i openclicky_2.0.0_amd64.deb || sudo apt-get -f install
```
依赖（deb 会声明）：`libwebkit2gtk-4.1-0`、`libgtk-3-0`、`libasound2`、`libxkbcommon0`（enigo 注入用）、`x11-utils`；构建时需要对应的 `-dev` 包，唯一来源是 `scripts/linux-deps.sh`（CI 的 `ci.yml` 与 `release.yml` 三个 job 都调它，`check-invariants.sh` 会拦住任何在 workflow 里内联 apt 列表的写法）。
`openclicky doctor` 应显示 `displays: N` 且 `screen recording: ok`。

### 5.1.1 glibc 下限 = Debian 12 的 2.36

产物能跑在哪，取决于**构建机**的 glibc，不取决于 `Cargo.toml`。`ubuntu-latest` 现在是 24.04（glibc 2.39），在那里链接出来的二进制**有风险**把 `GLIBC_2.39` 写进 `.dynsym`。这里是风险，不是必然：产物最终带哪些符号版本，取决于它自己和它依赖的库实际引用到哪些符号，一次构建也可能一个 2.39 符号都不引用。一旦真引用了，装到 Debian 12（2.36）或 Ubuntu 22.04（2.35）上就是加载期的 `version `GLIBC_2.39' not found`。对用户读作"下载坏了"，实际是构建目标选错了 libc。

于是定一个上限：**产物引用的最高符号版本不得超过 2.36**，2.36 就是 Debian 12 的 glibc，也是本文件声明支持的最老发行版。

| 发行版 | glibc | 在 2.36 上限下 |
|---|---|---|
| Debian 12 | 2.36 | 支持，最老一档，也是断言覆盖到的那一档 |
| Ubuntu 24.04（= `ubuntu-latest`） | 2.39 | 构建机能跑；产物是否引用 2.39 符号不确定，所以 CLI 不在其上构建 |
| Ubuntu 22.04 | 2.35 | 仍在支持列表内；未实测，见下 |

**Ubuntu 22.04 的 2.35 是未知，不是不支持。** 这条守卫只证明产物引用的最高符号版本不超过 2.36。它没有证明产物需要 2.36，也没有在任何 2.35 系统上跑过这个产物。把它移出支持列表需要一条 2.35 上的实测结果，目前没有，所以它在列表里，未知写在这里。

这条上限由 `scripts/check-glibc-floor.sh` 执行；`release.yml` 的 `build-linux` job 在 CLI 构建之后对真实产物跑一次，并把它实测到的最高版本打进日志：

```bash
bash scripts/check-glibc-floor.sh --highest --binary target/release/openclicky   # 打印实测最高版本
bash scripts/check-glibc-floor.sh --binary target/release/openclicky            # 超过 2.36 就 VIOLATION 并退出非零
objdump -T target/release/openclicky | bash scripts/check-glibc-floor.sh        # 也可以喂 stdin
```

**这条 2.36 保证覆盖两个产物。** CLI 在 `build-linux` 里构建并断言；窗口在 `desktop-linux`（同一个 bookworm 容器）里构建，构建时对 `.deb` 里的二进制断言一次，`smoke` 装完之后再断言一次。

`.AppImage` 不再发布：它需要 `/dev/fuse`（#188 换掉它的理由），而 `install.sh` 解包的是 `.deb`。

上限默认 2.36，用 `GLIBC_FLOOR_MAX=<x.y>`（或 `x.y.z`）覆盖；值不合这个形状就报 VIOLATION 并以 2 退出，不取前缀凑一个上限。`--binary` 指向的文件不存在时报 VIOLATION 并以 1 退出——没人读过的产物不算通过。只有两种情况打 `skipped:` 并以 0 退出：输入不是 ELF，或本机没有 GNU `objdump`。守卫本身有一条会红的用例：`scripts/prove-can-fail.d/glibc-floor.case` 把上限改成 9.99，再跑 `bash scripts/check-glibc-floor.sh --self-test`；self-test 喂 `scripts/fixtures/objdump-T-glibc-2.39.txt` 这个已知是 2.39 的输入，要求退出码为 1、且输出正好是那条点名 `GLIBC_2.39` 的 VIOLATION。上限解析不了之类的失败方式不算自检通过。

### 5.2 X11 与 Wayland
| 能力 | X11 | Wayland |
|---|---|---|
| 截图 | ✅ | ⚠️ 需 portal，可能只拿到单屏 |
| 文本注入 | ✅（XTest） | ❌ |
| 点击检测（带做） | ✅（XRecord） | ❌ |
| 全局热键 | ✅ | ⚠️ 视合成器 |

**Wayland 下启动必须打印明确提示**（"需要 X11 会话，或改用剪贴板手动粘贴"），不得假装可用。

### 5.3 开机自启（用户级）
```bash
mkdir -p ~/.config/autostart
cat > ~/.config/autostart/openclicky.desktop <<'DESK'
[Desktop Entry]
Type=Application
Name=OpenClicky
Exec=/usr/bin/openclicky --tray
X-GNOME-Autostart-enabled=true
DESK
```

### 5.4 升级 / 回滚 / 卸载
- 升级：`sudo dpkg -i` 新包；任务检查点同 3.4。
- 回滚：安装上一版包；DB 版本更高时只读。
- 卸载：`sudo dpkg -r openclicky`；数据手动删除 §2。
- 密钥：无 secret-service 时使用本地加密文件，删除账号会一并删除。

### 5.5 故障排查
| 现象 | 原因 | 处理 |
|---|---|---|
| `doctor` 无显示器 | 无 `DISPLAY`（SSH/无头） | 在图形会话中运行，或 `xvfb-run` 仅用于测试 |
| 注入不生效 | Wayland（XTest 不可用） | 切 X11 会话，或改用剪贴板手动粘贴 |
| 无 TTS | 未装 `spd-say`/`espeak-ng` | 安装任一，或只用字幕 |

---

## 6. 冒烟清单（每次发布必做，结果记 `06-acceptance.md`）

| # | 步骤 | 通过标准 |
|---|---|---|
| 1 | 安装产物 | 能在目标系统启动并打印版本+commit（`openclicky --version` → `2.0.0 (commit <sha>, built at unix <epoch>)`；`doctor` 首行也带 commit）。**已自动化**：`release.yml` 的 `smoke` job 在三平台装包、启动、要求出现窗口，见 `06-acceptance.md` §3 第 4 条 |
| 2 | `doctor` | 无 `E_*` 错误；权限与环境如实报告 |
| 3 | `selftest --out /tmp/shot.png` | 每块屏都有尺寸与字节数；图片能打开 |
| 4 | 配 key 后 `doctor --online` | 能列出模型；配置的模型在列表里 |
| 5 | `ask --text "hi"` | 有回答，用量 +1 |
| 6 | `voice --seconds 3` | 有转写、有回答 |
| 7 | `task "..."` | 状态、结果、`task_steps` 合理 |
| 8 | 卸载/清除 | 按 §2 清除后 `doctor` 显示无 key、无数据 |

---

## 7. 桌面壳（已落地，安装器待补）

当前可用形态（源码运行）：
```bash
cargo run -p openclicky-desktop        # 启动壳（main 窗口 + overlay 覆盖层）
# 按住 Ctrl+Alt+Space 说话，松开提问
```

仍需补齐（不改变已实现的行为）：
- 三平台安装器构建命令（`cargo tauri build`）与产物路径；**已验证**：run 45528604668 产出 dmg/app/NSIS exe/AppImage/deb，路径在 `target/release/bundle/<format>/`，由 `release.yml` 的 `desktop` job 收集。缺的只是合并后打 `v*` tag 让 `publish` 真正挂到 Release 页；
- 更新签名密钥（`TAURI_SIGNING_PRIVATE_KEY`）与公钥入库位置；
- 更新检查失败/回滚的用户可见行为；
- `Settings → General → Install & Relaunch` 的实际行为。

在此之前，**CLI 是唯一可交付入口**，Release 说明必须这样写，不能让用户以为有图形安装包。
