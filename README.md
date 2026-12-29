# Mynux 0.4

Mynux 是一门把 Linux 命令语法直接嵌进源码的新语言：`ls -la | grep ".rs" | wc -l` 这样的命令原样写在程序里，外层再用变量、函数、类、控制流、异常和模块组织逻辑。

```mynux
function main {
    let name "Mynux"
    echo "hello" $name
    ls -la | grep ".rs" | wc -l
}
```

它不是把源码翻译成 Bash：词法、语法、作用域、类型、异常和垃圾回收都由 Mynux 自己完成，只有外部 Linux 命令才作为独立进程交给系统执行。

## 0.4.0 代码里有什么

- 命令优先核心：变量、表达式、函数与闭包、类 / 继承 / 接口 / 枚举、控制流、异常、模块、标准库
- Linux 命令层：原始 argv、引号、变量展开、通配符、管道、重定向、`; && || &` 命令链、环境变量前缀、后台 Job
- 三种执行后端：
  - `mynux run`：树遍历解释器，完整功能，默认
  - `mynux vm`：字节码 VM，纯语言子集，`--max-steps N` 可设执行步数上限
  - `mynux native`：字节码经 Cranelift JIT 执行可证明的纯计算子集，不支持时回退 `run`，`--explain` 可看命中或回退原因（0.4 新增）
- 内建标准库 8 个模块：`fs`、`text`、`collections`、`json`、`process`、`math`、`time`、`random`
- 循环引用 GC：两个解释后端都能回收互相引用的 List / Map / Object
- 诊断：源码行列与 caret、调用栈、分类错误
- Rust workspace，13 个 crate（0.4 新增 `mynux-native`）
- 安装与发布工具：`installer/`（Windows Inno Setup 脚本、Linux 安装/卸载脚本、glibc 审计脚本）、`package-release.py`（发布打包脚本）

## 仓库结构

```text
crates/            Rust 源码（13 个 crate：ast / lexer / parser / resolver / command / gc / std / runtime / vm / native / mynuxc / tests / bench）
app/               一个示范性的 Mynux 项目（模块 + 标准库）
examples/          语言与后端示例
tests/             golden / vm / native / regression 固定测试用例
benchmarks/        基准输入、脚本与结果数据
installer/         Windows / Linux 安装脚本
independent-tests/ 独立生成的测试用例和生成器脚本
docs/              《Mynux 语言用户与 AI 使用指南》
mynux.toml         项目根配置
.cargo/config.toml Windows GNU 工具链链接器配置（rust-lld）
mynux.cmd / mynux.ps1                Windows 启动脚本
build-windows.ps1 / build-linux.sh   构建脚本
package-release.py                   发布打包脚本
```

## 构建

需要 Rust 工具链（2021 edition）：

```sh
cargo build --release --workspace
cargo test --workspace
```

Windows 用 `.\build-windows.ps1`，Linux 用 `sh ./build-linux.sh`。脚本依次做格式检查、workspace 单测、release 构建，再把产物放到仓库根目录并跑集成测试。

## 运行

```text
mynux run <file.mynux>          执行源文件（自动调用入口 main）
mynux vm [--max-steps N] <file> 字节码 VM 执行纯语言子集
mynux native [--explain] <file> 有限纯计算 JIT，不支持时回退 run
mynux check <file.mynux>        词法 / 语法 / 名字检查
mynux repl                      交互式会话
mynux commands [file]           列出可见命令与符号
mynux which <name>              显示名字解析结果
mynux test [tests_dir]          运行 golden、vm、native 与回归测试
mynux help [name]               帮助
mynux --version                 版本与构建信息
```

Windows 下用 `mynux.cmd` 启动，它会把 `bin\posix` 加进 PATH 再调用 `mynux.exe`。`bin\posix` 是发布包自带的 BusyBox-w32 命令集合；本仓库只放源码、不带这些第三方二进制。要直接上手运行、或者跑依赖外部命令的测试，请到 Releases 下载对应平台的发布包：

- `Mynux-0.4.0-Windows.zip`（解压完整目录后用 `.\mynux.cmd`）
- `Mynux-0.4.0-Linux.tar.gz`（x86_64，解压后 `./mynux`，包内附 `installer/linux/install.sh`）

## 文档

`docs/` 里只有《Mynux 语言用户与 AI 使用指南》（md 和 docx 各一份），配套版本 0.4.0，按初学者路线讲安装、基础语法、控制流、数据结构、函数与模块、文件与命令、错误处理与调试、面向对象、标准库、测试与工程化、三种后端以及给 AI 写代码的规范。

## 许可

MIT，见 LICENSE。