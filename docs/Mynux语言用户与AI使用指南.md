# Mynux 语言用户与 AI 使用指南

**配套版本：Mynux 0.4.0**  
**读者：第一次使用 Mynux 的人、需要生成/修改 Mynux 代码的 AI、继续维护语言的开发者**

## 1. 先认识 Mynux

Mynux 是命令优先、动态强类型的语言。它允许 Linux 命令保持原样，同时在外层使用变量、函数、类、控制流、异常、模块和标准库。

```mynux
function main {
    let name "Mynux"
    echo "hello" $name
    ls -la | grep ".rs" | wc -l
}
```

它不是把源码翻译成 Bash，也不是用 Bash 解释变量和类。Mynux 自己完成词法、语法、表达式、作用域、类型、异常和 GC；只有外部 Linux 命令才作为独立进程交给操作系统。

0.4.0 有三条执行路径：

| 命令 | 后端 | 适用范围 |
|---|---|---|
| `mynux run file.mynux` | 树遍历解释器 | 完整命令、模块、标准库、类、闭包、异常；默认推荐 |
| `mynux vm file.mynux` | 栈式字节码 VM | 纯语言子集；不支持的外部命令/模块等应改用 run |
| `mynux native file.mynux` | VM 字节码→Cranelift 机器码 | 可证明的 Int/Bool/有限 Text 纯计算；不支持时回退 run |

`native` 是 JIT 执行入口，不是把脚本输出为独立原生 exe 的 AOT 编译器。

## 2. 安装、解压与首次运行

### 2.1 Windows

完整解压 Windows ZIP，保留 `mynux.exe`、`mynux.cmd`、`bin/posix` 等相对目录。运行成品不需要 Rust，也不需要管理员权限。

在工程目录打开 PowerShell：

```powershell
.\mynux.cmd --version
.\mynux.cmd run examples\hello.mynux
.\mynux.cmd test
```

推荐显式使用 `mynux.cmd`，因为启动脚本会把随附 POSIX 命令目录加入 PATH。只复制 `mynux.exe`，或直接在没有配置 PATH 的终端中运行它，可能报 `mkdir`、`sh`、`sleep` 未找到。

如果将目录加入 PATH，仍建议调用 `mynux.cmd`，避免 Windows 优先选择同目录 exe 而绕过启动脚本。

### 2.2 Linux

完整解压 Linux tar.gz：

```sh
cd Mynux-Linux
chmod +x mynux mynuxc build-linux.sh bin/mynux-bench bin/mynux-perf
./mynux --version
./mynux run examples/hello.mynux
./mynux test
```

当前发布二进制面向 Linux x86_64。ARM、musl/Alpine 或其他架构应在目标环境从源码构建，不要假定 x86_64 ELF 可以直接运行。

### 2.3 从源码构建

只有修改源码、重新构建或运行 Rust 测试才需要 Rust：

```sh
cargo build --release --workspace
cargo test --workspace
```

Windows 可使用 `build-windows.ps1`，Linux 使用 `build-linux.sh`。Windows GNU 工具链要配现代 MinGW 链接器；过旧 ld 可能不认识新版本 Rust 使用的链接选项。普通用户应优先使用发布包，不必处理工具链。

## 3. 第一个程序与入口规则

新建 `hello.mynux`：

```mynux
function main {
    echo "Hello, Mynux!"
}
```

执行：

```text
mynux check hello.mynux
mynux run hello.mynux
```

程序先执行顶层语句，再自动调用顶层无参数 `main`。`main` 返回 Int 时作为退出码低 8 位；返回 Null 或不返回值时退出码为 0。main 返回 Bool、Text、Float 等属于入口类型错误。

`check` 做词法、语法和共同声明契约检查，不执行程序，也不是完整静态类型检查器。它能通过不代表运行时变量一定定义、参数类型一定匹配。

文件扩展名使用 `.mynux`。

## 4. 命令与表达式：最需要先学会的区别

### 4.1 `echo` 仍是命令

```mynux
let x 3
echo $x
echo (x + 2)
```

- `let x 3` 是变量声明。
- `echo` 是 Mynux 内建命令。
- `$x` 是命令参数中的变量展开。
- `(x + 2)` 是嵌入命令参数的表达式。

`echo` 的作用像 print，但语言类别仍是命令，因此可以参与输出捕获与重定向。不要把 `echo(x)` 当作通用函数调用语法。

### 4.2 命令参数与表达式变量写法

命令参数中，裸词默认是字面量；表达式中，变量直接写名字：

```mynux
let count 3
echo count       # 输出字面量 count
echo $count      # 输出 3
let total count + 1
set count count + 1
```

函数调用也是命令式，不加逗号：

```mynux
function add a:Int b:Int returns:Int {
    return a + b
}

function main {
    let result add 3 4
    echo (add $result 2)
}
```

新代码建议显式写 `$变量` 传参，少依赖历史裸标识符回退。外部命令和 `echo` 的裸数字保持原文，例如 `007` 不会自动变成整数 7。

### 4.3 一个名字如何被分派

首词可能对应语言声明、用户函数、类构造器、模块/对象成员、Mynux 内建、Shell 内建或 PATH 外部程序。运行时根据当前作用域和命令形态判断。需要强制外部命令时：

```mynux
command echo hello
command ls -la
```

需要完整系统 Shell 语法时：

```mynux
shell "echo $HOME && pwd"
```

`command` 仍按 argv 启动；`shell` 才把整段字符串交给系统 Shell。不要为了普通函数调用滥用二者。

### 4.4 注释与续行

`#` 在词首开始注释，字符串内和 `a#b` 中不开始注释：

```mynux
# 整行注释
echo "hash#inside"
echo a#b
echo hello # 行尾注释
```

行尾反斜杠可续行。Mynux 语句用换行分隔；`;` 在命令链中表示顺序执行，不是通用语句结束符。

## 5. 变量、常量和作用域

```mynux
let count 3
let name:Text "Mynux"
const PI 3.14
set count count + 1
```

- `let` 创建可变绑定。
- `const` 创建不可变绑定。
- `set` 修改最近可见的可变绑定，也可修改对象字段或 Map 键。
- 同一块内重复声明同名变量是错误；内层块可遮蔽外层变量。
- const、导入名、类名、函数名、`self` 和只读 `status` 不能被 set。

块遮蔽示例：

```mynux
let x 10
if true {
    let x 20
    echo "inner:" $x
}
echo "outer:" $x
```

标量参数按值绑定；List、Map、Object 是共享引用。函数内修改数字参数不会回写调用方，但 push 列表或修改对象字段会影响共享内容。

## 6. 类型与运算

### 6.1 主要类型

| 类型 | 说明 |
|---|---|
| Null | `null`，不能参与算术 |
| Bool | `true/false`，条件只接受 Bool |
| Int | 64 位有符号整数 |
| Float | 64 位浮点数 |
| Text | UTF-8 字符串；`String` 是兼容标注名 |
| Bytes | 二进制数据，常见成员 `.len` |
| List | 有序列表，可遍历、索引、push/pop |
| Map | Text 键映射，保留插入顺序 |
| Object | 类实例 |
| Enum | 类型化枚举值 |
| ProcessResult | `run` 返回，含 code/stdout/stderr |
| Job | 后台任务，支持状态与 wait |
| Error | catch 中的错误对象，含 message/code |

类型标注可用于变量、常量、set、函数参数、返回值和字段。`Any` 是运行时逃生标注，不代表静态类型推断。

### 6.2 强类型规则

```mynux
let a 2 + 3 * 4
let b (2 + 3) * 4
let text "hello " + "mynux"
let ok not (a == 0) and b > 10
```

不隐式混算：

- `1 + "2"` 报 TypeError。
- `1 + 1.0` 报 TypeError。
- `if count` 不合法，应写 `if count != 0`。

Int 溢出按补码回绕；除法向零截断；整数/浮点除零按语言错误处理。比较不支持 `1 < x < 3` 链式写法。没有 `++`、`--`、`**` 和三元 `?:`。

优先级从高到低为：成员/括号、 unary 正负、乘除余、加减、比较、not、and、or。`and/or` 短路。

### 6.3 字符串转义的两套规则

表达式字符串：

- 单引号保留反斜杠。
- 双引号解释 `\n`、`\t`、`\r`、`\\`、引号等语言转义。

命令参数：

- 单引号不展开变量与通配符。
- 双引号保护参数边界并允许 `$name`、`${name}`、`$?`、`$()`，但不把 `\n` 自动变成换行。

```mynux
let raw 'a\nb'
let decoded "a\nb"
printf "a\nb\n"
echo "name=$name status=$?"
```

需要 printf 解释换行时，把反斜杠序列交给 printf，不要依赖命令双引号转换。

## 7. 控制流

### 7.1 if / while

```mynux
if count == 3 {
    echo "three"
} else if count > 3 {
    echo "more"
} else {
    echo "less"
}

while count < 10 {
    set count count + 1
    if count == 8 { break }
}
```

`break/continue` 只能用于循环。函数体内的循环深度独立，不能借外层循环 break。

### 7.2 for

```mynux
let nums collections.range 1 5
for i in nums {
    echo $i
}
```

迭代规则：

| 值 | 每轮得到 |
|---|---|
| List | 元素 |
| Map | Text 键，按插入顺序 |
| Text | 单字符 Text，按 Unicode 标量值 |
| Bytes | 0..255 的 Int；tree 值层支持 |

进入循环时形成迭代快照。Map 要取值：

```mynux
for key in mapping {
    let value collections.get $mapping $key
    echo $key $value
}
```

### 7.3 match

```mynux
match code {
    case 0 { echo "ok" }
    case 1 { echo "retry" }
    default { echo "failed" }
}
```

主体与 case 做严格相等比较，执行首个匹配分支。default 放最后。不同类型不要依赖隐式转换匹配。

## 8. 函数、递归与闭包

### 8.1 定义与调用

```mynux
function add a:Int b:Int returns:Int {
    return a + b
}

function main {
    let total add 3 4
    let other add (1 + 2) 3
    echo "total:" $total "other:" $other
}
```

参数是位置参数，数量必须匹配。复合表达式作为参数时用括号。无参函数可在命令位置裸调用，具体表达式上下文遵循成员/命令求值规则。

### 8.2 递归

```mynux
function fact n:Int returns:Int {
    if n <= 1 { return 1 }
    return n * (fact (n - 1))
}
```

tree 使用大栈线程和深度诊断；不要把无限递归当成正常退出机制。

### 8.3 闭包

```mynux
function makeAdder base:Int {
    function inner x:Int returns:Int {
        return base + x
    }
    return inner
}

function main {
    let add5 makeAdder 5
    echo (add5 10)
}
```

闭包捕获定义时的词法环境，是活引用。容器、对象、环境和闭包形成循环时由 GC 处理，不应手动打破所有环来“帮助释放”。

### 8.4 return 与 exit

`return` 只用于函数；无表达式返回 Null。声明返回类型后会检查。`exit N` 结束整个程序，不被 try/catch 吞掉；capture/run 子上下文中的 exit 按子 Shell 隔离。

## 9. 类、接口、继承和枚举

### 9.1 类

```mynux
class User {
    field name Text
    field age Int

    constructor name:Text age:Int {
        set self.name name
        set self.age age
    }

    method greet returns:Text {
        return "Hello, " + self.name
    }

    method addAge n:Int returns:Int {
        set self.age self.age + n
        return self.age
    }
}

function main {
    let user User "Mynux" 1
    echo (user.greet)
    echo (user.addAge 2)
    echo $user.name $user.age
}
```

类名是构造命令。声明字段的类必须初始化全部字段；未声明字段不能随意添加。零参方法可写 `(user.greet)`，带参方法用 `(user.addAge 2)` 或命令形式。

### 9.2 类型别名

```mynux
type Age Int
type Years Age
let age:Years 7
```

别名透明，不创建新值、不做转换。循环别名和重复定义报错。

### 9.3 接口与继承

```mynux
interface Named {
    method name returns:Text
}
interface Speaker extends Named {
    method speak words:Text returns:Text
}

class Animal {
    field name Text
    constructor name:Text { set self.name name }
    method name returns:Text { return self.name }
}
class Dog extends Animal implements Speaker {
    method speak words:Text returns:Text { return words + "!" }
}
```

父类先定义；类单继承、接口可多继承、类可实现多个接口。接口检查方法参数和返回类型。父类标注接受子类对象，反向不成立。当前没有 `super`，不要自行发明调用语法。

### 9.4 枚举

```mynux
enum Color { Red Green Blue }
let color Color.Red
echo $color
match color {
    case Color.Red { echo "red" }
    default { echo "other" }
}
```

显示为 `Color.Red`，相等同时比较枚举名和变体名。未知变体与写入变体都会报错。当前不支持 `Red(值)` 这样的关联值枚举。

## 10. 异常与进程结果

### 10.1 try/catch/throw

```mynux
try {
    let text capture cat config.txt
    echo $text
} catch error {
    echo "read failed:" $error.message
    echo "code:" $error.code
}
```

`throw "text"` 产生 code 1 的错误；`throw error` 重抛时保留 message/code。return、exit、break、continue 是控制流，不应被 catch 转成普通错误。

### 10.2 capture 与 run

```mynux
let text capture cat a.txt
let result run grep "error" app.log
echo "code:" $result.code
echo "stdout:" $result.stdout
echo "stderr:" $result.stderr
```

- capture：成功返回去尾换行 stdout；非零抛 CommandError，不重复打印 stderr。
- run：始终用 ProcessResult 表达退出结果，非零不自动抛错。
- `$()`：与 capture 同类的命令替换。
- `$?` 或表达式 `status`：读取最近状态。

未找到命令为 127，可写：

```mynux
nosuch_command_xyz || echo "fallback"
```

## 11. Linux 命令兼容写法

### 11.1 展开

支持：

- `$name`、`${name}`、`$obj.field`、`$?`、`$last_job`；
- `$()` 命令替换；
- `~` 与 `~/...`；
- 未加引号的 `*`、`?`、`[...]`；
- `...$list` 将 List 展开成多个 argv；
- `(表达式)` 作为单个求值参数。

```mynux
let files collections.list "a.txt" "b c.txt"
printf "%s\n" ...$files
echo "today:$(date +%F)"
```

无匹配通配符保留原模式。引号关闭通配符。外部命令不经过 Shell 二次分词。

### 11.2 环境、路径与赋值

```mynux
FOO=bar env
NAME=value
echo ${NAME}
export TOKEN=abc
./run.sh
/bin/echo hello
```

含 `/` 或 `\` 的命令名按路径处理。Windows 下不要假定 `.sh` 自动具有 Linux shebang 执行机制，必要时显式使用适当解释器或 Linux 版。

### 11.3 管道与重定向

```mynux
ls -la | grep ".rs" | wc -l
printf "one\ntwo\n" > out.txt
printf "three\n" >> out.txt
cat < out.txt | sort
sh -c "echo out; echo err >&2" > both.txt 2>&1
```

支持 `> >> < 2> 2>> 2>&1`，按书写顺序生效。`2>&1 > file` 与 `> file 2>&1` 不同。

### 11.4 命令链与后台

```mynux
command false || echo fallback
sleep 1 &
let job last_job
echo $job.status
let code job.wait
echo $job.status $code
```

支持 `; && || &`。Job 有 id/pid/status/code 等状态，wait 返回退出码。交互式 fg/bg/jobs 控制不属于当前完整内建范围。

### 11.5 内建速查

| 内建 | 用法与说明 |
|---|---|
| cd | `cd [path]`，改变 Session cwd |
| pwd | 输出 Session cwd |
| echo | 参数以空格拼接并换行 |
| read | `read name`，从 stdin 读一行，EOF 返回 1 |
| export | `export NAME value` 或 `export NAME=value` |
| unset | 删除 Session 环境变量 |
| exit | 结束程序，缺省 0 |
| command | 强制外部命令，部分 Shell 内建回退 sh |
| shell | 把完整字符串交给系统 Shell |

## 12. 模块

项目根建议放置 `mynux.toml`：

```toml
name = "my-project"
```

`app/utils.mynux`：

```mynux
module app.utils

pub let version "1.0"

pub function double x:Int returns:Int {
    return x * 2
}

function secret returns:Int {
    return 42
}
```

主文件：

```mynux
import app.utils

function main {
    echo $utils.version
    echo (utils.double 21)
}
```

只有 pub 成员可导出。模块顶层只初始化一次并缓存；公开变量的读取反映模块当前绑定。循环导入报错。`std.*` 是内建模块，优先于本地同名模块。

VM 尚不承担完整模块系统；含 import 的程序默认使用 run。native 遇到模块会在副作用前回退 run。

## 13. 标准库

文档签名中的括号只是说明参数，不是调用语法。实际调用写 `let x fs.read_file $path` 或 `(fs.read_file $path)`。

### 13.1 std.fs

| 函数 | 说明 |
|---|---|
| `fs.read_file(path)` | 读取 UTF-8 文本 |
| `fs.write_file(path, content)` | 覆盖写文本 |
| `fs.append_file(path, content)` | 追加文本 |
| `fs.exists(path)` | 是否存在，Bool |
| `fs.list_dir(path)` | 排序后的目录项 List |
| `fs.mkdir(path)` | 递归创建目录 |
| `fs.remove(path)` | 删除文件或递归目录；谨慎使用 |
| `fs.cwd()` | 当前 Session cwd |

### 13.2 std.text

| 函数/方法 | 说明 |
|---|---|
| `text.lines(s)` / `s.lines` | 按行拆分 |
| `text.split(s, sep)` / `s.split sep` | 拆分文本 |
| `text.trim(s)` / `s.trim` | 去首尾空白 |
| `text.join(list, sep)` / `list.join sep` | 拼接 |
| `text.lower/upper` | 大小写转换 |
| `text.contains` / `s.contains needle` | 子串判断 |
| `text.replace` / `s.replace old new` | 全部替换 |
| `text.len` / `s.len` | 字符长度 |

Text 函数要求 Text 参数，不自动把数字转字符串。

### 13.3 std.collections

| 函数 | 说明 |
|---|---|
| `collections.list(a, b, ...)` | 构造 List |
| `collections.map(k1, v1, ...)` | 构造 Map |
| `collections.range(stop)` 或 `(start, stop)` | 半开整数范围 List |
| `collections.len(x)` | List/Map/Text/Bytes 长度 |
| `collections.keys/values(map)` | 键或值 List |
| `collections.has(map, key)` | 键存在性 |
| `collections.get(c, key, default?)` | Map/List 安全读取 |
| `collections.set(c, key, value)` | 原地修改 |
| `collections.push/pop` | List 末尾操作 |
| `collections.unique(list)` | 按首次出现顺序去重 |

List 支持 `.len .is_empty .first .last .get .contains .join .push .pop`；Map 支持 `.len .is_empty .keys .values .has .get .set .remove`。负索引和不存在键的 get 按当前安全读取规则返回 Null，需要写入或严格索引时仍应检查边界。

### 13.4 std.json

```mynux
import std.json
let obj json.parse "{\"name\":\"Mynux\",\"tags\":[\"linux\",\"command\"]}"
echo $obj.name
echo (json.stringify $obj)
```

JSON 对象转 Map，数组转 List。非法 JSON 报错；Object 实例等不支持值会报 TypeError；List/Map 循环引用也会报可捕获错误，不无限递归。

### 13.5 std.process

- `process.capture(cmd, arg...)`：argv 捕获，非零抛 CommandError。
- `process.run(cmd, arg...)`：返回 ProcessResult。
- `process.spawn(cmd, arg...)`：后台启动并返回 Job。

这些函数不经过 Shell；需要 Shell 语法时使用 `shell`。

## 14. 后端选择与 native 使用

### 14.1 默认怎么选

- 普通脚本、文件、模块、外部命令：`run`。
- 纯语言容器/类/异常，需要字节码路径：`vm`。
- 可证明的整数/Bool 热点：尝试 `native`，并用 run 对照。
- 不确定时：先 `run` 保证语义，再测试其他后端。

### 14.2 可运行的 native 示例

```mynux
function is_prime n:Int returns:Int {
    if n < 2 { return 0 }
    if n % 2 == 0 {
        if n == 2 { return 1 }
        return 0
    }
    let i 3
    while i * i <= n {
        if n % i == 0 { return 0 }
        set i i + 2
    }
    return 1
}

function count_primes n:Int returns:Int {
    let c 0
    let x 2
    while x <= n {
        if (is_prime x) == 1 { set c c + 1 }
        set x x + 1
    }
    return c
}

function main {
    let result (count_primes 10000)
    echo "primes:" $result
    return 0
}
```

运行：

```text
mynux native prime.mynux
mynux vm prime.mynux
mynux run prime.mynux
```

三者应输出 `primes: 1229`。native 快不代表可删掉对照；遇到新语法先验证一致性。

### 14.3 native 回退不是错误掩盖

只有“编译前确认不支持”才回退 run。语法错误、机器码编译错误和运行时错误应正常报告。容器、对象、模块、命令等程序可能仍能经 `mynux native` 得到正确结果，但那是因为回退，不应据此声称它们已被编译成机器码。

### 14.4 当前性能结论

在同机 `pi(10000)` 微基准中，Windows native 中位数约 0.107 ms、VM 约 13.22 ms、tree 约 58.44 ms、CPython 约 3.18 ms。该结果仅证明此纯整数热点；完整语言与 IO 不可套用。

## 15. CLI、测试与项目开发

### 15.1 CLI

| 命令 | 用途 |
|---|---|
| `mynux --version` | 版本、crate 数、平台 |
| `mynux run file` | 完整 tree 执行 |
| `mynux vm file` | 纯语言 VM 执行 |
| `mynux native file` | 原生白名单，必要时回退 run |
| `mynux check file` | 语法与共同契约检查 |
| `mynux repl` | 交互会话，`:quit`/`:exit` 退出 |
| `mynux commands [file]` | 查看可见命令与符号 |
| `mynux which name` | 查看名字解析 |
| `mynux help [name]` | 内建/关键字帮助 |
| `mynux test [tests_dir]` | 固定集成测试 |

### 15.2 测试目录

- `tests/golden`：输出、错误和退出码基准。
- `tests/regression`：与 sh 对照的原始 Linux 命令回归。
- `tests/vm`：tree 与 VM 差分。
- `tests/native`：native 结果对照与回退。

0.4.0 固定 95 项由 43 golden、30 VM 差分、10 native、12 sh 回归组成。添加功能时，同时添加正常例、错误例和后端差分，不能只测 happy path。

### 15.3 推荐开发流程

1. 明确语义属于前端、tree、VM 还是 native。
2. 先写最小复现与期望输出。
3. 修改共同语义时优先改前端或共享层，避免三个后端各写一套。
4. 跑定向 Rust 测试和固定集成。
5. native 新能力必须先验证所有 Chunk 与副作用边界，再考虑性能。
6. 保留原始输出；文档只写实际通过的结论。

## 16. AI 生成和修改 Mynux 代码的操作规范

### 16.1 生成代码前

AI 应先确认：

- 目标是写 Mynux 应用，还是修改 Mynux 编译器本体。
- 用户要求 run、VM、native 哪个后端。
- 是否包含外部命令、模块、容器、对象或异常；这些决定 native 是否真正命中。
- 当前系统 Windows 还是 Linux，路径与启动方式不同。

不要把 Python 的 `f(...)`、分号语句、列表字面量、缩进块或 Bash 的 `$((...))` 自动移植为 Mynux 语法。

### 16.2 推荐提示词模板

```text
请为 Mynux 0.4.0 编写程序，使用命令优先语法。
要求：
1. 默认兼容 mynux run；
2. 函数参数写成 name:Type，调用使用空格参数；
3. 命令参数引用变量用 $name，表达式中直接用 name；
4. 不使用泛型、async/await、关联值枚举、super；
5. 给出完整 .mynux 文件、运行命令和预期输出；
6. 如果声称支持 native，请同时给 run 对照，不要用回退冒充机器码命中。
```

### 16.3 AI 自检清单

- [ ] 是否有无参数 main，返回 Int/Null。
- [ ] `echo` 中变量是否写 `$`。
- [ ] 表达式中是否错误写成 `$x`。
- [ ] 函数参数数量、顺序和类型是否匹配。
- [ ] 条件是否 Bool。
- [ ] Int/Float/Text 是否发生隐式混算。
- [ ] Map for 是否把键误当值。
- [ ] capture 与 run 的非零行为是否选对。
- [ ] 模块是否有项目根、mynux.toml 与 pub。
- [ ] native 是否只包含可证明子集，是否有 run 对照。
- [ ] 示例是否实际运行，而不是只看语法猜测。

### 16.4 修改编译器本体时

先读《Mynux实时进度与续作交接》，再读工程详录和当前源码。恢复上下文时不能仅依赖聊天摘要。记录修改文件、最小复现、命令和退出码；若测试未跑，明确写“未验证”。不要为了让测试通过而改期望值掩盖语义差异。

## 17. 完整实战：读取文本并统计行

下面的程序展示标准库、函数、循环和条件；默认用 run：

```mynux
import std.fs
import std.text

function count_nonempty path:Text returns:Int {
    let content fs.read_file $path
    let rows content.lines
    let count 0
    for row in rows {
        let cleaned (text.trim $row)
        if cleaned != "" {
            set count count + 1
        }
    }
    return count
}

function main {
    let path "notes.txt"
    if (fs.exists $path) {
        let n count_nonempty $path
        echo "nonempty:" $n
    } else {
        echo "missing:" $path
    }
    return 0
}
```

运行前先 `mynux check`，再 `mynux run`。该例包含模块与 Text 方法，不属于当前 native 纯整数白名单。

## 18. 常见错误与排查

### 18.1 `echo $x` 为空

检查 x 是否已赋值、是否在同一作用域、变量名是否拼对。capture/run 子上下文中的 cd/export 不会泄漏到父会话。`echo x` 只输出字母 x。

### 18.2 Windows 报 mkdir/sh/sleep 未找到

使用 `.\mynux.cmd`，并确认 `bin/posix` 完整。不要把 exe 单独复制到别处后按完整发布版预期测试。

### 18.3 `mynux check` 通过但运行失败

check 不是完整静态类型检查。检查未定义变量、运行时参数、字段初始化、模块文件和外部命令退出状态。

### 18.4 native 与 run 结果不同

先保存最小源码和两者 stdout/stderr/exit code，再检查 Bool 输出、main 返回类型、const、除零、函数参数和控制流。不要为了发布而直接改其中一个期望输出。无法证明支持的语法应让 native 回退，而不是接受错误结果。

### 18.5 native 很快但程序包含容器/命令

它很可能回退到了 run，或测量的不是同一路径。检查版本、命令与原始性能输出；不要只根据 `native` 子命令名称推断机器码覆盖。

### 18.6 capture 失败看不到原 stderr

capture 将摘要放进错误，不自动重复打印。用 catch 输出 `$error.message`，或改用 run 后查看 `$result.stderr`。

### 18.7 模块找不到

确认 `mynux.toml`、点分路径对应文件、pub 和大小写。含模块程序使用 run，不要求 VM 承担尚未实现的模块系统。

### 18.8 循环对象显示为省略形式

`[...]`、`{...}` 是循环路径保护，不是数据被删除。JSON 遇循环会报错，因为 JSON 没有循环图表示。

## 19. 速查表

```mynux
# 变量
let x 1
const PI 3.14
set x x + 1
let name:Text "Mynux"

# 控制流
if x > 0 { echo "pos" } else { echo "nonpos" }
while x < 10 { set x x + 1 }
for i in nums { echo $i }
match x { case 1 { echo one } default { echo other } }

# 函数
function add a:Int b:Int returns:Int { return a + b }
let result add 1 2
echo (add $result 3)

# 命令
ls -la | grep ".rs" | wc -l
let out capture ls -la
let r run ls -la
echo $r.code $r.stdout $r.stderr
FOO=bar env
command false || echo fallback

# 异常
try { throw "boom" } catch e { echo $e.message $e.code }

# 后端
# mynux run app.mynux
# mynux vm pure.mynux
# mynux native prime.mynux
```

## 20. 当前能力边界

已实现并可使用的是命令层、动态强类型、结构化声明、模块、标准库、双解释后端、有限 native JIT 和循环 GC。不要按未来规划使用泛型、async/await、关联值枚举、super、完整 AOT、完整 native 对象/容器、分代 GC 或自举。

更详细的实现原因和性能证据见《Mynux语言设计实现与优化详录》；接续开发先看《Mynux实时进度与续作交接》。