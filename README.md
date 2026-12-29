# Mynux 0.5

Mynux 是一门把 Linux 命令语法直接嵌进源码的新语言：`ls -la | grep ".rs" | wc -l` 这样的命令原样写在程序里，外层再用变量、函数、类、控制流、异常和模块组织逻辑。

```mynux
function main {
    let name "Mynux"
    echo "hello" $name
    ls -la | grep ".rs" | wc -l
}
```

它不是把源码翻译成 Bash：词法、语法、作用域、类型、异常和垃圾回收都由 Mynux 自己完成，只有外部 Linux 命令才作为独立进程交给系统执行。

## 0.5.0 新变化

- **泛型**：擦除式泛型 `function f<T>(x:T) returns:T`，`run` / `vm` / `native` 均支持。
- **async / await**：`async function`、`await`、任务取消（`f.cancel()` / `async_cancel f`），目前仅 `run` 后端支持（单线程协作调度）。
- **关联值枚举**：`enum Result { Ok(v) Err(msg) }` 与 `match` 解构（仅 `run`）。
- **继承增强**：`extends` / `super` 支持跨文件继承（`import app.mod` 后 `extends mod.Base`）。
- **借用检查（可选）**：`mynux check --strict-borrow` 开启常量重赋值、借用逃逸、闭包捕获重赋值等静态诊断（默认关闭）。
- **标准库扩充**：原有 8 个模块（`fs`、`text`、`collections`、`json`、`process`、`math`、`time`、`random`）之外，新增 `std.regex`、`std.csv`、`std.net`、`std.crawl`（`run` 与 `vm` 可用，`native` 遇之回退 `run`）。
- **爬虫**：`std.crawl`（`fetch` / `fetch_opts` / `head` / `title` / `links` / `select` / `select_attr` / `crawl`）与命令行 `mynux crawl fetch <url>`、`mynux crawl <url> --max-pages N`。
- **包管理**：`mynux pkg add / install / verify / list / remove / prune`；语言 `import` 支持搜索 `vendor/`。registry 支持本地目录、`file://`、`http://`（暂不支持 `https://` 远端下载）。
- **独立 AOT**：`mynux aot <src.mynux> -o <out>` 生成不含解释器的独立 PE32+ / 静态 ELF64 可执行制品，只覆盖 Int / Bool / 有限 Text 的纯计算子集；当前 `.text` 窗口为 4KB，大程序暂不建议用 AOT。
- **内置工具**：`mynux lsp`（LSP 语言服务）、`mynux debug`（DAP 风格调试会话）、`mynux prof`（Profiler，支持 `--json`）。
- **步数上限**：`mynux run --max-steps N`、`mynux vm --max-steps N`、`mynux native --max-steps N`。
- **工程规模**：Rust workspace 16 个 crate（新增 `mynux-crawl`、`mynux-package`、`mynux-tools` 等，0.4 为 13 个）；固定集成测试 150 通过 / 0 失败 / 0 跳过（0.4.0 为 101 项）。

## 下载与运行

请到仓库的 [Releases](../../releases) 页面下载对应版本：

| 版本 | 文件 | 说明 |
|---|---|---|
| v0.5.0 | `Mynux-0.5.0-Windows.zip` | Windows x64，完整解压后运行 `.\mynux.cmd`（自带 `bin\posix` 命令集与 `mynux.exe` / `mynuxc.exe`） |
| v0.5.0 | `Mynux-0.5.0-Linux.tar.gz` | Linux x86_64，解压后 `./mynux`（包内附 `installer/linux/install.sh`、`uninstall.sh`） |
| v0.5.0 | `SHA256SUMS.txt` | 上面两个包的 SHA-256 |

0.5.0 发布包（去文档重打包后）的校验值，与仓库根目录 `SHA256SUMS.txt` 一致：

```text
a4ff6b019a8e66f8097281eedbc4982199a54240e81d857e3d762120cbb2ce94  Mynux-0.5.0-Windows.zip
8c024ee07357adb4f57852e11f702d4b7b3ec7060d675ac00440cdde2a771f95  Mynux-0.5.0-Linux.tar.gz
```

> 发布包打包时已把项目文档（`docs/`、各类 `.md` / `.docx`、包内 `README.txt`）全部去掉；包内只保留可运行程序、命令集、示例、测试用例/基准数据与安装脚本。`bin/posix` 下 BusyBox 的许可文本 `LICENSE-BusyBox.txt`、`SOURCE-BusyBox.txt` 属于第三方组件声明，保留。

## 命令行一览（0.5.0）

```text
mynux run [--max-steps N] <file.mynux>     执行源文件（自动调用入口 main）
mynux check [--strict-borrow] <file.mynux> 词法 / 语法 / 名字检查，--strict-borrow 开启借用静态诊断
mynux repl                                 交互式会话（共享变量、cwd、环境变量）
mynux commands [file.mynux]                列出关键字、内建、用户符号与 PATH 外部命令
mynux which [--file f] <name>              显示命令名解析结果
mynux help [name]                          内建 / 关键字 / CLI 命令帮助
mynux test [tests_dir]                     运行 golden、vm、native 与 Linux 回归对照
mynux vm [--max-steps N] <file.mynux>      字节码 VM 执行纯语言子集（默认上限一千万步）
mynux native [--explain] [--max-steps N] <file.mynux>
                                           字节码经 Cranelift JIT 执行可证明纯计算子集，不支持时回退 run
mynux aot <src.mynux> -o <out> [--max-steps N] [--explain]
                                           编译为独立可执行制品（PE32+ / 静态 ELF64）
mynux lsp                                  启动 LSP 语言服务（JSON-RPC over stdio）
mynux debug                                DAP 风格调试会话
mynux prof <file.mynux> [--json <out.json>] 运行 profiler 并输出文本 / JSON 报告
mynux pkg <add|install|verify|list|remove|prune> [...] 包管理，详见 mynux pkg --help
mynux crawl fetch <url> [...]              单次只读 GET
mynux crawl <url> [--max-pages N ...]      多页编排抓取，详见 mynux crawl --help
mynux --version                            版本与构建信息
```

三种执行后端的定位不变：`run` 是完整的树遍历解释器；`vm` 跑字节码，覆盖纯语言子集；`native` 用 Cranelift JIT 加速可证明的纯计算子集，不支持时自动回退 `run`。0.5 新增的 `aot` 则是把纯计算子集直接编译成不带解释器的独立可执行文件。

## 仓库结构

```text
crates/            Rust 源码（16 个 crate：ast / lexer / parser / resolver / command / gc / std / runtime / vm / native / crawl / package / tools / mynuxc / tests / bench）
app/               一个示范性的 Mynux 项目（模块 + 标准库）
examples/          语言与后端示例
tests/             golden / vm / native / regression / crawl / package / adversarial 固定测试用例
benchmarks/        基准输入、脚本与结果数据
installer/         Windows / Linux 安装脚本与 glibc 审计脚本
brand/             图标、横幅与吉祥物图片
independent-tests/ 独立生成的测试用例（cases、redteam-030、redteam-040）与生成器 / 运行脚本
docs/              唯一文档：《Mynux 语言用户与 AI 使用指南》（0.5.0 配套版）
mynux.toml         项目根配置
.cargo/config.toml Windows GNU 工具链链接器配置（rust-lld）
mynux.cmd / mynux.ps1                Windows 启动脚本
build-windows.ps1 / build-linux.sh   构建与验收脚本
package-release.py                   发布打包脚本
README.md / 使用说明.txt              项目说明与口语版使用说明
LICENSE / LICENSE-DOCS               软件 GPL-3.0 全文 / 文档 CC BY 4.0 说明
SHA256SUMS.txt                       0.5.0 发布包 SHA-256
```

仓库里不含：任何其他项目文档（设计文档、教程、测试/性能报告、交接记录等），也不含第三方二进制（`bin/posix` 的 BusyBox 由发布包提供）。

## 构建

需要 Rust 工具链（2021 edition）：

```sh
cargo build --release --workspace
cargo test --workspace
```

Windows 用 `.\build-windows.ps1`，Linux 用 `sh ./build-linux.sh`。脚本做格式检查、workspace 单测、release 构建，再跑集成测试。想直接运行而不想编译，用 Releases 里的发布包（发布包带 `bin\posix` 命令集；仓库源码不带）。

## 文档

`docs/` 里只有《Mynux 语言用户与 AI 使用指南》这一份文档（md 与 docx 内容相同），配套版本 **0.5.0**，原样未改写。它面向零基础读者，按章节讲安装、基础语法、控制流、数据结构、函数与模块、文件与命令、错误处理与调试、面向对象、标准库、测试与工程化、三种后端；第 17 章专门说明 0.5.0 新增能力（泛型、async、关联值枚举、借用检查、`std.regex` / `std.csv` / `std.net` / `std.crawl`、`mynux pkg`、`mynux crawl`、AOT、LSP / 调试器 / Profiler）与各后端的支持边界。

## 许可

- **软件、源码与发布包：GNU General Public License v3.0（GPL-3.0）**。适用于 Mynux 的所有版本（0.3.0、0.4.0、0.5.0 及以后）的源码、解释器、编译器、运行时、标准库、命令行工具、安装脚本与发布包。完整条款见根目录 [LICENSE](LICENSE)（GPL-3.0 全文）；本仓库的 0.5.0 源码与 v0.5.0 Release 的发布包即为其对应源代码与二进制。
- **文档与文字内容：Creative Commons Attribution 4.0 International（CC BY 4.0）**。适用于《Mynux 语言用户与 AI 使用指南》（md / docx）、本 README、`使用说明.txt` 与 `LICENSE-DOCS`。你可以自由共享、演绎，包括商业用途，惟须署名（作者：chiller-slacker，项目：Mynux）、提供许可链接并注明是否修改。详见 [LICENSE-DOCS](LICENSE-DOCS)。

> 自本次仓库更新起，本仓库所有版本统一适用 GPL-3.0 + CC BY 4.0；此前版本 Release 说明中的旧许可表述以本仓库 LICENSE 与 LICENSE-DOCS 为准。