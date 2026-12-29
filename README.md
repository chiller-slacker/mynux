# Mynux 0.3

Mynux 是一门把 Linux 命令语法直接嵌进源码的新语言：`ls -la | grep ".rs" | wc -l` 这样的命令原样写在程序里，外层再用变量、函数、类、控制流、异常和模块组织逻辑。

```mynux
function main {
    let name "Mynux"
    echo "hello" $name
    ls -la | grep ".rs" | wc -l
}
```

它不是把源码翻译成 Bash：词法、语法、作用域、类型、异常和垃圾回收都由 Mynux 自己完成，只有外部 Linux 命令才作为独立进程交给系统执行。

## 0.3.0 代码里有什么

- 命令优先核心：变量、表达式、函数与闭包、类 / 继承 / 接口 / 枚举、控制流、异常、模块、标准库
- Linux 命令层：原始 argv、引号、变量展开、通配符、管道、重定向、`; && || &` 命令链、环境变量前缀、后台 Job
- 两套执行后端：默认的树遍历解释器（完整功能）和字节码 VM（纯语言子集：容器、类、try/catch、类型标注等）
- 循环引用 GC：两个后端都能回收互相引用的 List / Map / Object
- 诊断：源码行列与 caret、调用栈、分类错误
- Rust workspace，12 个 crate

## 仓库结构

```text
crates/            Rust 源码（12 个 crate：lexer / parser / resolver / runtime / vm / gc / std / command / tests / bench ...）
app/               一个示范性的 Mynux 项目（模块 + 标准库）
examples/          语言与后端示例
tests/             golden / vm / regression 固定测试用例
benchmarks/        基准输入与脚本
independent-tests/ 独立生成的测试用例和生成器脚本
docs/              《Mynux 语言用户与 AI 使用指南》
mynux.toml         项目根配置
mynux.cmd / mynux.ps1        Windows 启动脚本
build-windows.ps1 / build-linux.sh   构建脚本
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
mynux run <file.mynux>     执行源文件（自动调用入口 main）
mynux vm <file.mynux>      字节码 VM 执行纯语言子集
mynux check <file.mynux>   词法 / 语法 / 名字检查
mynux repl                 交互式会话
mynux commands [file]      列出可见命令与符号
mynux which <name>         显示名字解析结果
mynux test [tests_dir]     运行集成测试
mynux help [name]          帮助
```

Windows 下用 `mynux.cmd` 启动，它会把 `bin\posix` 加进 PATH 再调用 `mynux.exe`。`bin\posix` 是发布包自带的 BusyBox-w32 命令集合；本仓库只放源码、不带这些第三方二进制。要直接上手运行、或者跑依赖外部命令的测试，请到 Releases 下载对应平台的发布包：

- `Mynux-0.3-Windows.zip`
- `Mynux-0.3-Linux.tar.gz`（x86_64）

## 文档

`docs/` 里只放了《Mynux 语言用户与 AI 使用指南》（md 和 docx 各一份）。这份指南标注的配套版本是 0.4.0，语法、标准库、命令层的内容和 0.3 基本通用，但其中 `mynux native` 后端、`tests/native` 等是 0.4 才加入的，0.3 没有。0.3 的实际形态以本仓库源码和发布包为准。

## 许可

MIT，见 LICENSE。
