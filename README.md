# Mynux — 嵌合 Linux 命令语法的新语言

Mynux 是一门把 Linux 命令语法直接嵌进源码的新语言：`ls -la | grep ".rs" | wc -l` 这样的命令原样写在程序里，外层再用变量、函数、类、控制流、异常和模块组织逻辑。

```mynux
function main {
    let name "Mynux"
    echo "hello" $name
    ls -la | grep ".rs" | wc -l
}
```

它不是把源码翻译成 Bash：词法、语法、作用域、类型、异常和垃圾回收都由 Mynux 自己完成，只有外部 Linux 命令才作为独立进程交给系统执行。

本仓库是 **Mynux 唯一的官方仓库**，按目录完整保存了 **0.3 → 0.4 → 0.5 → 0.6** 四个版本的源码与安装/发布包，并在 Releases 中保留 v0.3.0、v0.4.0、v0.5.0、v0.6.0 四个版本。

## 版本目录总览

| 目录 | 版本 | 源码 | 发布包（免安装） | 对应 Release |
|---|---|---|---|---|
| `0.3/` | 0.3.0 | `0.3/source/`（1377 个文件，12 个 crate） | `0.3/release/Mynux-0.3-Windows.zip`、`Mynux-0.3-Linux.tar.gz`、`SHA256SUMS.txt` | [v0.3.0](https://github.com/chiller-slacker/mynux/releases/tag/v0.3.0) |
| `0.4/` | 0.4.0 | `0.4/source/`（1585 个文件，13 个 crate） | `0.4/release/Mynux-0.4.0-Windows.zip`、`Mynux-0.4.0-Linux.tar.gz`、`SHA256SUMS.txt` | [v0.4.0](https://github.com/chiller-slacker/mynux/releases/tag/v0.4.0) |
| `0.5/` | 0.5.0 | `0.5/source/`（1859 个文件，16 个 crate） | `0.5/release/Mynux-0.5.0-Windows.zip`、`Mynux-0.5.0-Linux.tar.gz`、`SHA256SUMS.txt` | [v0.5.0](https://github.com/chiller-slacker/mynux/releases/tag/v0.5.0) |
| `0.6/` | 0.6.0 | `0.6/source/`（2026 个文件，16 个 crate） | `0.6/release/Mynux-0.6.0-Windows.zip`、`Mynux-0.6.0-Linux.tar.gz`、`SHA256SUMS.txt` | [v0.6.0](https://github.com/chiller-slacker/mynux/releases/tag/v0.6.0) |

每个 `0.x/release/` 里的文件与对应 GitHub Release 的附件是同一份文件（可对照 `SHA256SUMS.txt` 校验）。

## 仓库结构

```text
README.md                                本说明（CC BY 4.0）
使用说明.txt                              口语版使用说明（CC BY 4.0）
LICENSE                                  Apache License 2.0（Apache-2.0）全文
LICENSE-DOCS                             文档许可说明：CC BY 4.0（含法律文本全文）
docs/Mynux语言用户与AI使用指南.md          全仓库唯一一份文档（0.6.0 配套版，Markdown，CC BY 4.0）
docs/Mynux语言用户与AI使用指南.docx        同一份指南的 Word 版（CC BY 4.0）
0.3/source/  + 0.3/release/             0.3.0 源码与发布包
0.4/source/  + 0.4/release/             0.4.0 源码与发布包
0.5/source/  + 0.5/release/             0.5.0 源码与发布包
0.6/source/  + 0.6/release/             0.6.0 源码与发布包
```

- **文档只有一份**：整仓库只保留 `docs/Mynux语言用户与 AI 使用指南`（md + docx，互为同一内容），取 0.6.0 配套版（正文 1–16 章以 0.4.0 稳定回退线的基础语法为主，第 17 章说明 0.5.0 新增能力，第 18 章说明 0.6.0 与验证状态）。0.3、0.4、0.5 不另附各自版本的指南；各早期版本与 0.6.0 的差异可看下面的“版本演进”和各自源码。
- **各版本源码均为完整代码**：`0.x/source/` 包含 `crates/`、`app/`、`examples/`、`tests/`、`benchmarks/`、`independent-tests/`（用例与生成/运行脚本）、`installer/`（0.4、0.5、0.6）、构建与打包脚本、Cargo 配置等；只剔除了文档、构建残留以及独立测试的历史运行结果/报告数据（`results/`、`reports/`），并去掉了各版本原来的旧 README/使用说明/旧 LICENSE（统一以仓库根为准）。
- **发布包内容**：每个版本的 Windows zip / Linux tar.gz 均已去掉包内夹带的项目文档（`docs/`、`.md`/`.docx`、包内 `README.txt` 等），不重复塞使用指南；包内只保留可运行程序、命令集（Windows 包 `bin/posix` 的 BusyBox，其 `LICENSE-BusyBox.txt`、`SOURCE-BusyBox.txt` 第三方声明保留）、示例、测试/基准数据与安装脚本。
- **关于安装程序（Setup `.exe` / `.run` / `.deb`）**：0.4～0.6 的图形/一键安装程序（`Mynux-Setup-*.exe`、`.run`、`mynux_*.deb`）内嵌了多份正文文档，在不重新编译的前提下无法剥离，因此没有放进仓库与 Release；请直接用上面的 zip / tar.gz 免安装包（解压即可运行）。0.5、0.6 Linux tar.gz 内仍附带 `installer/linux/install.sh` 与 `uninstall.sh` 可用于安装到本机。

## 版本演进（0.3 → 0.4 → 0.5 → 0.6）

- **0.3.0**：命令优先核心（变量、表达式、函数与闭包、类 / 继承 / 接口 / 枚举、控制流、异常、模块）；Linux 命令层（原始 argv、引号、变量展开、通配符、管道、重定向、`; && || &` 命令链、环境变量前缀、后台 Job）；两种执行后端 `run`（树遍历解释器）与 `vm`（字节码 VM，纯语言子集）；循环引用 GC；源码行列与调用栈诊断；Rust workspace 12 个 crate。
- **0.4.0**：新增 `mynux native` 后端（字节码经 Cranelift JIT 执行可证明的纯计算子集，不支持时回退 `run`，`--explain` 查看命中/回退）；`vm --max-steps N`；标准库 8 个模块（新增 `math`、`time`、`random`）；workspace 13 个 crate（新增 `mynux-native`）；新增 `installer/`（Windows Inno Setup 脚本、Linux 安装/卸载脚本、glibc 审计）与 `package-release.py`；固定集成测试 81 → 101 项。
- **0.5.0**：擦除式泛型 `function f<T>(x:T) returns:T`；`async` / `await` 与任务取消（仅 `run`）；关联值枚举与 `match` 解构（仅 `run`）；`extends` / `super` 跨文件继承；`mynux check --strict-borrow` 可选借用检查；标准库新增 `std.regex`、`std.csv`、`std.net`、`std.crawl`（`run`/`vm` 可用，`native` 回退 `run`）；爬虫命令行 `mynux crawl fetch <url>` / `mynux crawl <url> --max-pages N`；包管理 `mynux pkg add/install/verify/list/remove/prune` + `vendor/` import；独立 AOT `mynux aot <src> -o <out>`（PE32+ / 静态 ELF64，不含解释器，Int/Bool/有限 Text 纯计算子集，当前 `.text` 窗口 4KB）；内置工具 `mynux lsp`、`mynux debug`（DAP 风格）、`mynux prof [--json]`；`run`/`vm`/`native` 均支持 `--max-steps N`；workspace 16 个 crate（新增 `mynux-crawl`、`mynux-package`、`mynux-tools` 等）；固定集成测试 150 项全过。
- **0.6.0**：缺陷集中清零与全面加固。依据四路独立测试发现的约 80 条缺陷，集中修复命令层、语法、模块、VM/native、异常、GC、爬虫、诊断与双端差异，强调“不静默算错、后端同规则”；优化 StackFrame 函数调用（`Rc<str>`）；完善发布门禁、Source 洁净与 Linux glibc 2.35 兼容；workspace 仍为 16 个 crate，固定集成测试提升到 **211 通过 / 0 失败 / 0 跳过**（0.5.0 为 150 项）。

## 各版本下载、安装与运行

### 直接使用发布包（推荐）

Windows（四个版本通用）：解压对应的 `Mynux-*-Windows.zip`，完整保留目录（`bin\posix` 要跟着），然后：

```text
.\mynux.cmd --version
.\mynux.cmd run examples\hello.mynux
.\mynux.cmd test
```

Linux（x86_64）：解压对应的 `Mynux-*-Linux.tar.gz`，然后：

```text
cd Mynux-0.3-Linux / Mynux-0.4.0-Linux / Mynux-0.5.0-Linux / Mynux-0.6.0-Linux
./mynux --version
./mynux run examples/hello.mynux
```

0.4.0、0.5.0 与 0.6.0 的 Linux 包内附 `installer/linux/install.sh`、`uninstall.sh`，可安装到本机（例如 `./installer/linux/install.sh --release ../Mynux-0.6.0-Linux.tar.gz`）；0.3.0 的 Linux 包为纯免安装目录。

各版本发布包 SHA-256（也见各 `0.x/release/SHA256SUMS.txt` 与对应 Release 的 `SHA256SUMS.txt`）：

```text
# 0.3.0
bfe01bbcf6c64ba09c7618983213f6aad11f3b3db8fa2ccb306d42c02f4353c5  Mynux-0.3-Windows.zip
c8d875d36185284a2d548c34497ae9cde364babe28f7bffb7fd104f0ef76af47  Mynux-0.3-Linux.tar.gz
# 0.4.0
2c763a45aaf88a8894cfd4238d451ae05ba5be05d22af8bb7eafded87da9981d  Mynux-0.4.0-Windows.zip
586a326c65b319f4d78ac409a2bc0378ea43062f7ab961170a86ad96f1156bab  Mynux-0.4.0-Linux.tar.gz
# 0.5.0
a4ff6b019a8e66f8097281eedbc4982199a54240e81d857e3d762120cbb2ce94  Mynux-0.5.0-Windows.zip
8c024ee07357adb4f57852e11f702d4b7b3ec7060d675ac00440cdde2a771f95  Mynux-0.5.0-Linux.tar.gz
# 0.6.0
cb002caea88191187a9dbe86220151e890a46ac0d13cb976870e23fa07198e35  Mynux-0.6.0-Windows.zip
ffaa0b473a8c3e5ae64d3c81e98b0909a4de7baae9576c4f558e0407d77548bb  Mynux-0.6.0-Linux.tar.gz
```

### 命令行一览（0.6.0，早期版本见各自 `source/` 与 `mynux help`）

```text
mynux run [--max-steps N] <file.mynux>     执行源文件（自动调用入口 main）
mynux check [--strict-borrow] <file.mynux> 词法 / 语法 / 名字检查
mynux repl                                 交互式会话
mynux commands [file.mynux]                列出关键字、内建、用户符号与 PATH 外部命令
mynux which [--file f] <name>              名字解析结果
mynux help [name]                          帮助
mynux test [tests_dir]                     运行固定集成测试
mynux vm [--max-steps N] <file.mynux>      字节码 VM（0.3 起）
mynux native [--explain] [--max-steps N] <file.mynux>   Cranelift JIT 纯计算子集（0.4 起）
mynux aot <src.mynux> -o <out> [...]       独立可执行制品（0.5 起）
mynux lsp | debug | prof ...               LSP / 调试器 / Profiler（0.5 起）
mynux pkg <subcommand> [...]               包管理（0.5 起）
mynux crawl fetch <url> / crawl <url> ...  爬虫（0.5 起）
mynux --version                            版本与构建信息
```

### 从源码构建

需要 Rust 工具链（2021 edition），进入对应版本的源码目录：

```sh
cd 0.6/source        # 或 0.5/source、0.4/source、0.3/source
cargo build --release --workspace
cargo test --workspace
```

Windows 用 `.\build-windows.ps1`，Linux 用 `sh ./build-linux.sh`。源码目录不带 `bin/posix` 那些第三方命令二进制；要跑依赖 `ls`、`grep` 等外部命令的示例或测试，用对应版本的发布包更省事。0.5 与 0.6 源码运行 `.mynux` 程序不需要 Python；Python 只用于 `package-release.py`、`installer/linux/build_oneclick.py` 与 `independent-tests` 脚本。

## 文档

整仓库只有一份文档：`docs/Mynux语言用户与AI使用指南.md` 与同名 `.docx`（内容相同），为 **0.6.0 配套版**，原样未改写。它面向零基础读者，讲安装、基础语法、控制流、数据结构、函数与模块、文件与命令、错误处理与调试、面向对象、标准库、测试与工程化、三种后端；第 17 章说明 0.5.0 新增能力（泛型、async、关联值枚举、借用检查、`std.regex`/`std.csv`/`std.net`/`std.crawl`、`mynux pkg`、`mynux crawl`、AOT、LSP/调试器/Profiler）与各后端边界，第 18 章说明 0.6.0 加固与验证状态。

## 许可

- **软件、源码与发布包：Apache License 2.0（Apache-2.0）**。适用于 0.3.0、0.4.0、0.5.0、0.6.0 及以后所有版本的源码、解释器、编译器、运行时、标准库、命令行工具、安装脚本、发布包与可执行文件；完整条款见根目录 [LICENSE](LICENSE)（Apache-2.0 全文）。本仓库各版本的源码与发布包即为对应的源代码与二进制。第三方组件（如 Windows 包 `bin/posix` 下的 BusyBox）仍按其各自许可授权，相关许可声明文件原样保留。
- **文档与文字内容：Creative Commons Attribution 4.0 International（CC BY 4.0）**。适用于《Mynux 语言用户与 AI 使用指南》（md / docx）、本 README、`使用说明.txt` 与 `LICENSE-DOCS`。你可以自由共享、演绎，包括商业用途，惟须署名（作者：chiller-slacker，项目：Mynux）、提供许可链接并注明是否修改。详见 [LICENSE-DOCS](LICENSE-DOCS)。

> 四个版本统一适用 Apache-2.0（软件/源码/发布包）+ CC BY 4.0（文档）；第三方组件按其各自许可授权，声明文件保留。