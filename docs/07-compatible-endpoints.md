# 07 · 把端点换成别家

这一页讲怎么让 OpenClicky 去打一个 OpenAI 兼容端点，以及换完之后哪些能力会形变。

**这是选项，不是推荐路径。** 默认配置打 `https://api.openai.com/v1`，那条路是我们自己每天跑的。换成 LiteLLM、OpenRouter、vLLM、LM Studio 是你的选择，代价在下面写清楚了，要不要付是你判断。

## 什么情况下值得看

- 你已经有 LiteLLM 这类网关，公司所有 key 都从那儿发。
- 你希望用本机推理服务处理截图，并愿意核对它有没有向外转发。
- 你在 OpenAI 上遇到地区或支付限制，想换一个入口。

如果你只是想让它能用，不需要读这一页，默认配置就是最短路径。

## 改哪几个键

运行 `openclicky doctor` 查看配置文件路径。手动编辑前从托盘退出应用，保存后重新打开。只按热键不会重新读取文件。保留配置中的其他字段。

**换服务商前先核对目标。** 全新安装可按 [README](../README.md#fresh-setup-for-a-custom-endpoint) 先设置地址和模型。已有密钥时，使用主干源码构建的客户端时，在设置窗口一起填写新地址和对应密钥，再获取模型、选择并保存。v2.2.0 用户请勿直接改地址后沿用旧密钥。

切换或恢复服务商时，核对 `stt_base_url`、`fast_model` 和 `deep_model`。设置窗口不会重置这三个字段。自定义转写地址也会收到当前密钥。若只想测试 `chat_model`，将快档和深档留空。

```toml
config_version = 1

[provider]
kind = "openai_compatible"
base_url = "http://127.0.0.1:4000/v1"
chat_model = "gpt-4o"

# 语音提问和听写共用此地址与当前密钥。留空时使用 base_url。
stt_base_url = ""
stt_model = "whisper-1"
```

| 键 | 作用 | 空着会怎样 |
|---|---|---|
| `provider.kind` | `openai` / `anthropic` / `openai_compatible` | 默认 `openai` |
| `provider.base_url` | 聊天与列模型的根地址，必须以 http 开头 | 校验会报错 |
| `provider.chat_model` | 主模型 | 语音那条路直接返回「还没选择模型」 |
| `provider.fast_model` | 快档，路由给短问题 | 回落到 `chat_model` |
| `provider.deep_model` | 深档，路由给需要思考的问题 | 回落到 `chat_model` |
| `provider.stt_base_url` | 语音提问与听写的转写地址 | 跟 `base_url` 一样 |
| `provider.stt_model` | 转写模型名 | 未配置时默认 `whisper-1` |

指向 Anthropic 原生端点时 `kind = "anthropic"`，走的是另一套请求体，本文不覆盖。

## 对方至少要能给的东西

| 能力 | 用在哪 | 缺了会怎样 |
|---|---|---|
| `GET /models` | 设置页列出模型，保存时复核所选模型 | 无法通过设置页保存 |
| `POST /chat/completions` | 全部问答 | 一切都不工作 |
| 同一路由的 SSE 流式 | 打字和按热键提问 | 仅支持非流式时无法正常接收回答 |
| 图像输入 | 让模型根据屏幕回答并指向目标 | 请求可能被拒绝，或回答与屏幕无关 |
| `tools` 字段 | 后台任务 | 任务跑不了，问答不受影响 |
| `POST /audio/transcriptions` | 语音提问和听写 | 两者都无法转写，仍可打字提问 |

打字与语音提问都使用流式回复。后台任务使用非流式回复。能列出模型只说明列表请求成功，还要分别验证聊天、看图、转写和工具调用。

## 四个例子

地址都填到 `/v1` 为止，不要带具体路由。模型名以对方 `/models` 的输出为准，不要照抄这里的形状。

**LiteLLM 网关**

```toml
kind = "openai_compatible"
base_url = "http://127.0.0.1:4000/v1"
chat_model = "gpt-4o"
```

key 填 LiteLLM 发给你的虚拟 key，不是上游的 OpenAI key。

**OpenRouter**

```toml
kind = "openai_compatible"
base_url = "https://openrouter.ai/api/v1"
chat_model = "openai/gpt-4o"
```

使用列表返回的完整模型 ID，保留 `openai/gpt-4o` 这样的厂商前缀。校验可能只匹配最后一段，保存成功后还需实际提问。

**vLLM**

```toml
kind = "openai_compatible"
base_url = "http://127.0.0.1:8000/v1"
chat_model = "<你 serve 的那个模型名>"
```

`chat_model` 必须和 `vllm serve` 里的模型名一致，不是 HuggingFace 仓库路径。

**LM Studio**

```toml
kind = "openai_compatible"
base_url = "http://localhost:1234/v1"
chat_model = "<载入模型在 /v1/models 里的 id>"
```

LM Studio 就在 App 里点开 Local Server，然后：

```bash
curl -s http://localhost:1234/v1/models | head
```

把返回的 id 抄进 `chat_model`。

先确认对方活着，再改配置：

```bash
curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:4000/v1/models
```

这个 `curl` 没有携带密钥。200 表示列表请求成功，401 表示服务要求身份验证。核对客户端保存的密钥时，请使用下文的联网检查并实际提问。

## 代价

这一节是本文的重点。上面每一条都能做到，但都不是白拿的。

**1. 你的屏幕会经过第三方**

提问时它会截屏，把每块屏幕编码成 JPEG 塞进请求体。同一次请求里还有问的那句话、当前前台应用名、每块屏幕的尺寸与坐标，以及你让它记住的那些偏好（`openclicky memory` 能列出来）。

使用默认地址时，截图和提示词发往 OpenAI。使用第三方网关时，网关会收到这些内容，还可能转发给上游模型服务。使用本地地址时，请求先到本机服务。确认它只在本机处理数据，再决定是否发送。

提问前请隐藏所有显示器上的敏感信息。还要单独核对转写服务的地址。

没有「只发文字不发图」的开关，但两条提问路径的降级方式不一样。按住热键那条没有屏幕录制权限就直接报错，问题不发出；打字问那条没有权限时照常回答，只是不带图、也不指向。

**2. 视觉能力变成你要自己确认的事**

让屏幕显示一段无敏感内容的随机文字，按下文的命令询问并核对原文。纯文本模型可能拒绝图片，也可能在没有读图的情况下回答。

**3. 语音提问和听写都需要转写**

松开热键后，客户端先转写录音，再把问题发给聊天模型。`stt_base_url` 为空时，转写请求发往 `base_url` 下的 `/audio/transcriptions`。单独设置转写地址时，该服务会收到录音和当前密钥。只使用你信任且接受同一密钥的服务。接口只提供聊天时，先用打字提问。

**4. 朗读使用系统语音**

朗读用的是操作系统自己的声音，macOS 上是 `say`，Windows 上是 `System.Speech`，Linux 上是 `spd-say` 或 `espeak-ng`。所以换端点**不会**让朗读变成对方的 TTS，本机有声音就照常朗读。

反过来，本机没有可用的声音时（Linux 少装 `speech-dispatcher`，或者 `say` 调不起来），这一轮会：

- 弹一条 `E_TTS` 提示，说明改为字幕与剪贴板；
- 把答案复制到剪贴板；
- 用字幕把答案显示出来（`voice.captions` 为 true，默认就是 true）；
- 指针不再等朗读结束，而是固定活 4000 毫秒（`UNSPOKEN_POINTER_MS`）。

所以「没有语音合成时指针跟着字幕走」这句话的成因是**本机没有声音**，不是你换了端点。本地模型本身不会造成这个。

**5. 音色是本机的，不是端点的**

`provider.tts_voice` 会被读，喂给 `say -v`。填一个本机没装的音色时会被忽略并用默认音色。端点给不了音色，也换不了声音引擎。

**6. 保存 key 会先探一次 `/models`**

设置页保存前会请求 `/models` 并核对所选模型。服务如果允许匿名列出模型，列表成功也无法验证密钥。命令行的 `openclicky set-key --no-check` 会跳过检查，仍需实际提问验证。密钥从标准输入读到文件结束，终端可能回显。避免把密钥放进命令或日志。

## 改完怎么确认

先运行离线的 `openclicky doctor`。核对地址、模型和权限后，再按需运行联网检查。后面的命令可能产生费用。

```bash
openclicky doctor --online
```

有密钥时会尝试列出模型。v2.2.0 的联网检查到此为止。当前主干还会向 `chat_model` 发一次非流式请求，使用合成的蓝色小图，即使列模型失败也可能发出。答对颜色只能作为初步信号，仍需验证真实画面和指向。

```bash
openclicky ask --text "我屏幕上写了什么"
```

先确认提问程序已获得录屏权限，再核对回答和输出里的 `model:`。如果配置了快档或深档，实际提问可能使用不同的模型。用桌面热键另做一次语音提问，检查转写、朗读以及箭头或圆圈的位置。

听写单独验：

```bash
openclicky dictate --seconds 3
```

它会把转写出的文字打进你的光标位置。先在一个空窗口里试，不要去浏览器地址栏试。

## 回滚

恢复原服务商时，一起核对聊天地址、转写地址、模型和对应密钥。默认密钥按 `provider/default` 存储，改配置文件不会自动找回原密钥。使用主干源码构建的客户端时，在设置窗口重新填写原地址和原密钥，选择模型并保存。完整退出再重开，确认配置仍可用。
