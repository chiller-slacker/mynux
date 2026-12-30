# Mynux 语言用户与 AI 使用指南

**配套版本：Mynux 0.6.0（正文 1–16 章以 0.4.0 稳定回退线的基础语法为主；0.5.0 与 0.6.0 新增能力见第 17 章、第 18 章；当前验证状态见第 18.0 节）**
**主要读者：没有编程基础，准备从安装开始，按章节顺序动手学会 Mynux 的人**
**学习主线：环境 → 语法 → 控制流 → 数据结构 → 函数与模块 → 错误与调试 → 面向对象 → 标准库 → 测试与工程化 → 进阶**

0.6.0 已定版。本文示例以 0.6.0 的语法与契约编写，关键示例与回归集已在 Windows/Kali 验证；正文中的代码片段只说明局部写法，完整可运行示例见随包 `examples/` 与 `tests/`。版本状态与最终验证证据见 18.0。

## 1. 认识 Mynux 与学习路线

### 1.1 Mynux 是什么

Mynux 是一门命令优先的编程语言。你写的程序可以理解成一份按顺序交给计算机执行的操作清单：先保存数据，再做计算和判断，最后把结果输出到屏幕或文件。

它有两个适合边学边做的特点：

- 可以使用变量、条件、循环、函数、类、文件读写、异常处理等常见编程结构。
- 可以直接写 `ls`、`grep`、`cat` 这类系统命令，并用管道、重定向处理数据，不必先把这些命令改写成函数调用。

下面是一条命令示例：列出文件，筛选文件名中带 `.rs` 的行，再统计行数。

```text
ls -la | grep ".rs" | wc -l
```

现在不需要记住这条命令。先把最基本的程序结构练熟，再逐步把命令层加进来。

### 1.2 这本教程怎么用

不要只读代码。每遇到一个完整示例，都按下面四步做：

1. 自己新建同名的 `.mynux` 文件。
2. 照着输入代码，不要先翻到预期输出。
3. 先预测结果，再运行程序。
4. 改一个数字或一句话，观察输出怎样变化。

每章末尾有练习，先独立完成，再对照附录 A。教程默认在 Windows 上操作；Linux 命令在对应小节给出。两条平台上的语言行为一致，差别只在启动命令和随附命令集。

### 1.3 版本与验证状态

本教程面向 Mynux **0.6.0 正式版**。固定集结果、审计问题处置与后端边界集中列在第 18.0 节；源码、双端验收、发布包和安装闭环均已完成。教程不声称 ARM、Alpine/musl 等其他架构或环境已经支持。

正文第 1–16 章主要讲基础语法。0.5.0 新增特性见第 17 章；**0.6 的行为变更与当前验证状态见第 18 章，从 0.5 升级时应阅读**。

### 1.4 先记住的执行后端

全书默认使用 `mynux run`。它支持完整语言、外部命令、模块和标准库，最适合学习和日常脚本。

`vm` 和 `native` 是另外两种执行后端，初学阶段不需要理解。第 16 章会说明它们各自的适用范围。遇到含模块、文件读写或外部命令的程序，不要改用 `vm` 试错，直接用 `run`。

## 2. 安装与第一次运行

### 2.1 Windows：图形安装向导

0.6 Windows 安装器文件名为 `Mynux-Setup-0.6.0.exe`。双击并按向导步骤操作：

1. **安装范围**：向导可选“当前用户”或“所有用户”。默认当前用户，不需要管理员权限；切换到所有用户时才会触发 UAC 提权。
2. **安装位置**：默认装到系统程序目录下的 `Mynux`，向导中可以改。
3. **可选组件**：向导里可以勾选是否把 Mynux 加入 PATH、是否安装示例 `examples`、测试 `tests`、文档 `docs`、是否关联 `.mynux` 源码文件、是否创建桌面快捷方式。开始菜单会创建 Mynux 入口和卸载项。
4. **PATH 处理**：即使勾选加入 PATH，安装器也只追加自己这一条目，不会清空你原有的 PATH；卸载时只移除这一条目。
5. **卸载**：通过开始菜单的“卸载 Mynux”或系统“应用与功能”移除。卸载只删除安装器写入的文件、注册表关联和 PATH 条目，不触碰你自己写的项目目录。

安装完成后，在开始菜单或终端中启动 Mynux。启动入口指向 `mynux.cmd`，它会把随附的 `bin\posix` 命令集临时加入命令搜索路径。

### 2.2 Linux：一键安装与卸载（.run / .deb / tar 包）

0.6 Linux 的交付形式为 `Mynux-Setup-0.6.0.run`、`mynux_0.6.0_amd64.deb` 与 `Mynux-0.6.0-Linux.tar.gz`，均已随定版发布。安装方式如下：

**用户范围（默认，不需要 root）**，安装到 `~/.local`：

Linux 支持三种安装方式（推荐前两种一键方式）；三者均已通过隔离安装/解包验收：

**方式 A：一键自解压安装程序 `Mynux-Setup-0.6.0.run`（通用发行版，默认免 root）**

单文件自带全部程序，无需先解压，默认装到 `~/.local` 并自动向 `~/.bashrc` 写入托管 PATH 块：

```sh
chmod +x Mynux-Setup-0.6.0.run
./Mynux-Setup-0.6.0.run                 # 交互确认后安装；非交互加 --yes
# 新开终端即可直接使用；当前终端立即生效：
export PATH="$HOME/.local/bin:$PATH"
mynux --version

# 一键卸载（自动清除文件和 .bashrc 的托管 PATH 块）：
./Mynux-Setup-0.6.0.run --uninstall --yes
```

系统范围安装（需要 root）：`sudo ./Mynux-Setup-0.6.0.run --scope system`（默认 `/usr/local`）。

**方式 B：Debian / Ubuntu / Kali 原生包 `mynux_0.6.0_amd64.deb`**

用系统包管理器安装，文件落在 `/usr/lib/mynux`，命令通过 `/usr/bin/mynux` 直接可用（无需配置 PATH）：

```sh
sudo apt install ./mynux_0.6.0_amd64.deb     # 或 sudo dpkg -i mynux_0.6.0_amd64.deb
mynux --version
sudo apt remove mynux                         # 或 sudo dpkg -r mynux（自动清除 /usr/lib/mynux 与软链接）
```

**方式 C：压缩包内引导脚本（手动解包）**

```sh
tar -xzf Mynux-0.6.0-Linux.tar.gz
cd Mynux-0.6.0-Linux
./installer/linux/install.sh --release ../Mynux-0.6.0-Linux.tar.gz --update-path
```

常用可选参数：

- `--prefix DIR`：自定义安装前缀，二进制落到 `DIR/bin`，数据落到 `DIR/share/mynux`。
- `--update-path`：把 `DIR/bin` 追加到 `~/.bashrc` 的托管块中，幂等去重，卸载时只移除该托管块（`.run` 默认开启）。
- `--no-desktop`：不创建桌面条目。
- `--scope system`：安装到 `/usr/local`，需要 root；非 root 会直接报错退出。

```sh
# 自定义前缀并更新 PATH
./installer/linux/install.sh --release ../Mynux-0.6.0-Linux.tar.gz --prefix /opt/mynux --update-path

# 系统范围（需 root）
sudo ./installer/linux/install.sh --release ../Mynux-0.6.0-Linux.tar.gz --scope system
```

**卸载**：安装后，卸载脚本位于 `<prefix>/share/mynux/installer/linux/uninstall.sh`。默认用户范围对应 `~/.local/share/mynux/installer/linux/uninstall.sh`：

```sh
~/.local/share/mynux/installer/linux/uninstall.sh --yes
```

自定义过 `--prefix` 时，卸载也要带上同一个前缀：

```sh
/opt/mynux/share/mynux/installer/linux/uninstall.sh --prefix /opt/mynux --yes
```

卸载按安装清单逐文件移除，保留你自己的项目文件。

### 2.3 安装自检：固定集成测试

安装完成后，先运行版本检查，再跑固定集成测试。

Windows（PowerShell）：

```powershell
.\mynux.cmd --version
.\mynux.cmd test
```

Linux：

```sh
mynux --version
mynux test
```

定版安装后的版本信息应以 `mynux 0.6.0` 开头。`test` 会运行随附的 golden、VM、native 与回归对照用例；Linux 安装后会自动在 `<prefix>/share/mynux/tests` 查找测试目录。Windows Setup.exe 与 Linux .run 均已在隔离目录完成安装→固定集 **211/0/0**→卸载闭环。这一步只验证安装程序及随附测试，不需要你先学会写代码。

### 2.4 准备编辑器

可以用记事本、VS Code 或其他纯文本编辑器。保存时注意三点：

- 文件扩展名是 `.mynux`，不要让系统把真实文件名变成 `hello.mynux.txt`。
- 编码使用 UTF-8。
- 不要存成 Word 文档。

### 2.5 第一个程序

在工作目录新建 `hello.mynux`，输入下面三行：

<!-- example: 01_hello -->
```mynux
function main {
    echo "Hello, Mynux!"
}
```

运行：

```powershell
.\mynux.cmd run hello.mynux
```

Linux 上用 `./mynux run hello.mynux`。预期输出：

```text
Hello, Mynux!
```

### 2.6 安装练习

1. 不看上文，独立写出 Windows 下的版本检查命令。
2. 解释 Linux 用户范围安装默认落到哪个目录，`--scope system` 为什么需要 root。
3. 运行固定测试，记录你看到的版本号和测试汇总。

## 3. 第一个程序与基础语法

### 3.1 文件与命令

每条 Mynux 语句的第一个词是命令词，后面用空白分隔参数。命令词可以是：

- 语言关键字：`let`、`const`、`set`、`function`、`class`、`if`、`for`、`while`、`match`、`try`、`import` 等。
- Mynux 内建命令：`cd`、`pwd`、`echo`、`read`、`export`、`unset`、`exit`、`command`、`shell`。
- 用户函数、类构造器、已导入模块的成员。
- 系统 PATH 上的外部命令。

上一章的 `echo "Hello, Mynux!"` 里，`echo` 是命令词，引号里的文字是参数。

### 3.2 变量：let、set、const

程序经常需要先记住一个值，稍后继续使用。`let` 创建可变变量，`set` 修改已有的可变变量，`const` 创建不允许修改的常量。

<!-- example: 02_variables -->
```mynux
function main {
    let name "小林"
    let count 2
    const COURSE "Mynux"

    set count count + 1
    let next count + 1

    echo "name:" $name
    echo "course:" $COURSE
    echo "count:" $count
    echo "next:" $next
    echo "count + 10:" (count + 10)
}
```

预期输出：

```text
name: 小林
course: Mynux
count: 3
next: 4
count + 10: 13
```

`set count count + 1` 的意思是：先算右侧当前 count 加 1，再把结果写回 count。Mynux 不用 `=` 做普通变量赋值，而是用 `let` 和 `set`。常量不能被 `set` 修改，重复声明同名变量也是错误；内层代码块可以暂时遮蔽外层同名变量。

### 3.3 命令参数与表达式里的变量写法

这是初学者最容易混淆的规则，先看表：

| 位置 | 读取变量的写法 | 示例 |
|---|---|---|
| 命令参数 | 在变量名前加 `$` | `echo $count` |
| 表达式 | 直接写变量名 | `let next count + 1` |
| 字符串插值 | 双引号字符串中用 `$name` 或 `${name}`（命令参数与表达式都适用） | `echo "hello $name"`、`let s "id=${id}"` |

命令参数中的裸词默认就是普通文字。假设 count 的值为 3：

```text
echo count       # 输出文字 count
echo $count      # 输出变量值 3
```

表达式里直接写 `count + 1`，不要写 `$count + 1`。但**双引号字符串内部**使用的是插值语法，和命令参数一致：

```mynux
let name "abc"
let x 1
let a "f=$name.txt"       # f=abc.txt（.txt 后缀按文件名保留）
let b "f=${name}.txt"     # f=abc.txt（花括号明确变量边界）
let c "a=${x}b"          # a=1b；表达式里的双引号字符串同样插值
let d 'a=${x}b'          # a=${x}b；单引号是纯字面量
echo "echo: $name"        # 命令参数与表达式字符串规则相同
```

插值支持 `$name`、`${name}`、字段 `$obj.field`、下标 `${items[0]}`、链式下标 `${m[0][1]}` / `$m[0][1]`、位置参数 `$0..$9`、`$@`、`$#`、状态 `$?` 以及命令替换 `$(...)`（tree 后端；VM 对命令替换仍按子集限制拒绝）。`${...}` 的变量边界明确，复杂的点后缀请写 `${name}.json`，不要依赖裸 `$name.json` 的解析；下标表达式内若需要字符串，优先用单引号（如 `${m['x']}`），避免与外层双引号发生二次转义。未声明变量的插值在运行时展开为空串，`check` 会给出 E1204 警告（不使退出码非零）。转义差异：命令参数的双引号保留 `\n` 字面（shell 风格），表达式双引号字符串按语言字符串解码 `\n`、`\t`、`\0`；写 `\$` 可阻止插值。

命令参数中的裸 `true` / `false` / `null` 是**真正的 Bool / Null**，不是文本：

```text
collections.map "k" false     # {"k": false}，不是 {"k": "false"}
json.stringify null           # null，不是 "null"
echo true                     # 仍然输出文字 true（echo 是内建，不做求值）
```

调用用户函数/方法时，形参有显式类型且调用者是字面词时，会按声明类型解析该词的变量值（如 `add count 4` 里的 `count` 若为 3，则传 3）。

### 3.3.1 下标访问 `$v[i]`

List、Text、Map 支持下标：

| 表达式 | 结果 |
|---|---|
| `$list[0]` | 第 0 个元素 |
| `$text[0]` | 第 0 个**字符**（按 Unicode 字符计，不是字节） |
| `$map[0]` | 第 0 个键（插入顺序） |

越界是显式错误（退出码 1），不会返回 null，也不会退回成文本拼接（旧版本会把 `$a[0]` 静默输出成 `[1, 2, 3][0]`）。下标必须写在紧贴的位置：`$a[0]`；`$a [0]` 是三个独立词。

链式下标按从左到右逐级取值：`$m[0][1]`、`${m[0][1]}`、`${m[0]}[1]` 等价；若第一级结果不是 List/Text/Map，继续下标会报 TypeError（不会再拼出 `10[0]` 这类旧文本）。紧贴的下标后可以继续接文本，例如 `A$m[0][1]B` 是一个词 `A20B`。在双引号内，`"$m[0][1]"`、`"${m[0][1]}"` 同理。

### 3.4 括号、表达式与注释

`echo "count + 10:" (count + 10)` 中，第一个参数是文字，第二个参数是括号里的表达式结果。函数调用或复合表达式作为命令参数时，也常用括号明确边界。

`#` 在词首开始注释，注释是写给人看的说明，程序不执行它。字符串里的 `#` 不是注释起点。

```text
# 整行注释
echo "hash#inside"
echo hello           # 行尾注释
```

Mynux 语句按换行分隔，不写分号。不要把 Python 的缩进块、Bash 的 `$((...))` 直接搬过来。

### 3.5 命名规则

变量名应表达用途，例如 `total`、`user_name`、`file_path`。名字不要使用语言关键字，也尽量不要和内建命令、外部命令同名。函数名、类名同理。

### 3.6 main 的返回值

入门程序可以不写 `return`，此时 main 返回 Null，进程退出码为 0；也可以写 `return 0` 明确表示正常结束。

main 的返回值只接受 Int 或 Null。返回 Int 时，低 8 位作为退出码；返回 Bool、Text、Float 等会报 TypeError。`return` 与 `exit` 的区别在第 10 章说明。

### 3.7 本章练习

1. 新建 `my_hello.mynux`，输出一句包含自己名字的中文问候。
2. 创建变量 `length` 和 `width`，计算长方形的面积与周长。
3. 解释 `echo total` 与 `echo $total` 的区别，再用程序验证。

## 4. 类型与运算

### 4.1 五种常见类型

| 类型 | 例子 | 适合保存 |
|---|---|---|
| Int | `42`、`-3` | 整数、次数、编号 |
| Float | `3.14`、`0.75` | 带小数的数值 |
| Text | `"hello"`、`"中文"` | 文字 |
| Bool | `true`、`false` | 是或否 |
| Null | `null` | 没有值或尚未提供值 |

<!-- example: 03_types -->
```mynux
function main {
    let quantity 3
    let price 19.5
    let course "Mynux"
    let ready true
    let missing null

    let doubled quantity * 2
    let greeting "Hello, " + course
    let both_ready ready and false

    echo "doubled:" $doubled
    echo "greeting:" $greeting
    echo "price:" $price
    echo "both_ready:" $both_ready
    echo "missing:" $missing
}
```

预期输出：

```text
doubled: 6
greeting: Hello, Mynux
price: 19.5
both_ready: false
missing: null
```

### 4.2 动态强类型：不隐式混算

Mynux 是动态强类型语言。“动态”表示变量值在运行时确定；“强类型”表示它不会随意把数字和文字混在一起计算。

`1 + "2"` 不合法，一边是 Int，另一边是 Text；`1 + 1.0` 也不合法，Int 与 Float 不会自动混合。条件同样只接受 Bool，不能把 `0` 当作 false。需要把数字转成文本时，用第 13 章的 `text.from_int` 等显式函数。

### 4.3 常见运算

| 运算 | 写法 | 说明 |
|---|---|---|
| 加减乘除余 | `+ - * / %` | Int 与 Int、Float 与 Float 分别运算 |
| 文本拼接 | `"hello " + "Mynux"` | 两边都必须是 Text |
| 比较 | `== != < <= > >=` | 比较结果通常是 Bool |
| 逻辑 | `and or not` | 操作数必须是 Bool；and/or 短路 |
| 分组 | `(2 + 3) * 4` | 括号改变计算顺序 |

Int 除法向零截断。整数和浮点除零都会报错。整数运算溢出按补码回绕。Mynux 没有 `++`、`--`、`**` 和三元 `?:`，不要按其他语言的习惯补写。

### 4.4 文本的两套引号

表达式中的双引号字符串会解释 `\n`、`\t`、`\\` 等语言转义；单引号更偏向保留反斜杠。命令参数中的引号还负责保护参数边界和变量展开。

因此，表达式字符串与 `printf` 等外部命令的参数不要凭直觉混用。需要 `printf` 解释换行时，把 `\n` 作为命令参数交给它。

### 4.5 本章练习

1. 判断 `2 + 3 * 4` 与 `(2 + 3) * 4` 的结果，再用程序验证。
2. 解释为什么 `1 + "2"` 会报错。
3. 写一个完整程序，拼接自己的姓与名，并输出一个 Bool 逻辑结果。

## 5. 控制流

### 5.1 if / else if / else

`if` 根据一个 Bool 条件决定是否执行代码块。条件为 true 执行第一段，否则进入后续分支。

<!-- example: 04_conditions -->
```mynux
function main {
    let score 86

    if score >= 90 {
        echo "优秀"
    } else if score >= 60 {
        echo "合格"
    } else {
        echo "需要复习"
    }

    let code 1
    match code {
        case 0 { echo "执行成功" }
        case 1 { echo "需要重试" }
        default { echo "其他状态" }
    }
}
```

预期输出：

```text
合格
需要重试
```

条件按从上到下的顺序检查。score 为 86，第一个条件不成立，第二个条件成立，所以只执行“合格”分支。条件必须得到 Bool：正确写法是 `if count != 0`，不是 `if count`。

复合条件可以这样写：

```text
score >= 60 and score < 90
ready or is_admin
not finished
```

这些只是语法片段，变量要先在完整程序中定义。

### 5.2 match：固定值分支

`match` 把主体值与各个 case 做严格相等比较，执行第一个匹配分支；`default` 处理前面都没匹配的情况，放在最后。比较两边类型不同（非 Null）会抛 TypeError，不要让 Int 主体去匹配 Text 模式。

不要把 match 当成范围判断工具。分数区间、年龄区间仍适合用 if。

### 5.3 while：条件成立就继续

<!-- example: 05_loops -->
```mynux
import std.collections

function main {
    let i 1
    let sum 0

    while i <= 5 {
        set sum sum + i
        set i i + 1
    }
    echo "while sum:" $sum

    let numbers collections.range 1 5
    for n in numbers {
        echo "for item:" $n
    }
}
```

预期输出：

```text
while sum: 15
for item: 1
for item: 2
for item: 3
for item: 4
```

while 示例每轮做两件事：把当前 i 加到 sum，再让 i 增加 1。漏掉第二步，条件可能一直成立，程序就不会正常结束。

### 5.4 for：逐个取出元素

for 适合遍历 List、Map 和 Text。`collections.range 1 5` 生成从 1 开始到 5 之前结束的整数列表，也就是 1、2、3、4。这种“包含起点、不包含终点”的范围叫半开区间。先把 range 保存到变量，再写 `for n in numbers`，不要在 `in` 后直接拼接函数调用。

### 5.5 break 与 continue

`break` 立即结束当前循环，`continue` 跳过本轮剩余部分并进入下一轮。它们只能用于循环内部。写循环前先回答三个问题：初始值是什么、什么时候继续、每轮什么变化会让循环最终结束。

### 5.6 本章练习

1. 把示例中的 score 改成 59、90，分别预测输出。
2. 用 while 计算 1 到 10 的和。
3. 用 while 计算 2、4、6、8、10 的和。
4. 解释 `collections.range 1 5` 为什么没有输出 5。

## 6. 数据结构

### 6.1 List：有顺序的一组值

List 适合保存名单、数字序列和一组文件。下面同时看 Map：Map 保存“键到值”的对应关系，例如科目到成绩；Map 的键是 Text，并保留插入顺序。

<!-- example: 06_collections -->
```mynux
import std.collections
import std.text

function main {
    let nums collections.list 10 20 30
    collections.push $nums 40

    echo "length:" (collections.len $nums)
    echo "first:" (collections.get $nums 0)
    echo "joined:" (nums.join "-")

    let scores collections.map "math" 90 "linux" 95
    for subject in scores {
        let score collections.get $scores $subject
        echo "score:" $subject $score
    }

    let raw "  a,b,c  "
    let cleaned (text.trim "$raw")
    let parts text.split "$cleaned" ","
    echo "parts:" (parts.join "|")
}
```

预期输出：

```text
length: 4
first: 10
joined: 10-20-30-40
score: math 90
score: linux 95
parts: a|b|c
```

### 6.2 Map 循环得到的是键

`for subject in scores` 每轮得到的是 `math`、`linux` 这样的键，不是成绩。需要成绩时，再用 `collections.get $scores $subject` 读取。

List 和 Map 是共享引用。把同一个容器传给函数后，在函数内 push 或 set 会影响共享内容；数字、文本等标量参数则按值绑定。

### 6.3 文本与 JSON

Text 就是一段 UTF-8 文字。`std.text` 提供拆分、去空白、拼接等操作，见第 13 章。JSON 对象在 Mynux 中读成 Map，JSON 数组读成 List；`json.parse` 把 JSON 文本转成 Map/List，`json.stringify` 把 Map/List 转回 JSON 文本。

### 6.4 显式类型转换

Mynux 不做隐式数值转换。需要把 Int、Float、Bool 拼进文本时，用 `std.text` 的显式转换函数：

- `text.from_int(x)`：Int 转 Text，保留负号。
- `text.from_float(x)`：Float 转 Text。
- `text.from_bool(x)`：Bool 转 Text，`true` 得到 `"true"`，`false` 得到 `"false"`。

三个函数都严格检查参数类型，不接受 Float 隐式取整，也不接受 Int 隐式转 Float。完整用法和失败提示见 13.3。

### 6.5 栈与队列：用 List 实现两种思想

栈和队列是两种最基础的数据组织思想，0.4.0 没有单独提供 Stack 或 Queue 类型，用 List 就可以实现。

- **栈（Stack）**：后进先出。用 `push` 追加到末尾，用 `pop` 取出末尾元素，最后进去的最先出来。
- **队列（Queue）**：先进先出。新元素追加到末尾，队首在列表开头；取出队首后，剩余部分用切片得到。

<!-- example: 16_stack_queue -->
```mynux
import std.collections

function main {
    let stack collections.list
    collections.push $stack "a"
    collections.push $stack "b"
    collections.push $stack "c"
    echo "stack-top:" (collections.pop $stack)
    echo "stack-left:" $stack

    let queue collections.list "first" "second"
    collections.push $queue "third"
    echo "queue-head:" (collections.get $queue 0)
    let rest collections.slice $queue 1 (collections.len $queue)
    echo "queue-rest:" $rest
}
```

预期输出：

```text
stack-top: c
stack-left: ["a", "b"]
queue-head: first
queue-rest: ["second", "third"]
```

队首出队这里用切片取剩余部分；数据量大时频繁切队首会有额外开销，这是用 List 模拟队列的固有代价，理解思想即可。

### 6.6 列表的排序、反转与切片

`collections.sort`、`collections.reverse`、`collections.slice` 都返回新列表，不改动原列表。

<!-- example: sort_text -->
```mynux
import std.text
import std.collections

function main {
    let words collections.list "cherry" "apple" "banana" "apple"
    let sorted collections.sort $words
    echo "sorted:" $sorted
    echo "original:" $words
    echo "reversed:" (collections.reverse $words)
    echo "slice:" (collections.slice $words 1 3)

    let n 42
    let flag true
    echo "label:" ("n=" + (text.from_int $n))
    echo "flag:" (text.from_bool $flag)
}
```

预期输出：

```text
sorted: ["apple", "apple", "banana", "cherry"]
original: ["cherry", "apple", "banana", "apple"]
reversed: ["apple", "banana", "apple", "cherry"]
slice: ["apple", "banana"]
label: n=42
flag: true
```

几点规则需要记住：

- `sort` 是稳定排序，相等元素保持原来的相对顺序；只支持全 Int 或全 Text 的同类型列表，Int 按数值、Text 按字典序。
- `slice(list, start, end)` 的区间是 `[start, end)`，起点包含、终点不含；越界会报错，不做自动截断。

### 6.7 本章练习

1. 创建一个包含三科成绩的 Map，输出每科成绩和总分。
2. 预测 Map 遍历时变量得到键还是值，并运行验证。
3. 把 `" one , two , three "` 去首尾空白，再按逗号拆分。
4. 用 List 实现一个栈，依次推入 1、2、3，连取两次栈顶，观察剩余元素。

## 7. 函数

### 7.1 定义、参数与返回值

函数把一段可重复使用的逻辑封装起来。参数是调用时提供的数据，返回值是函数算出的结果。

<!-- example: 07_functions -->
```mynux
function add a:Int b:Int returns:Int {
    return a + b
}

function rectangle_area width:Int height:Int returns:Int {
    return width * height
}

function main {
    let total add 3 4
    let area rectangle_area 5 3

    echo "total:" $total
    echo "area:" $area
    echo "nested:" (add $total 2)
}
```

预期输出：

```text
total: 7
area: 15
nested: 9
```

函数定义中的 `a:Int` 表示参数 a 需要 Int；`returns:Int` 表示返回值需要 Int。调用时参数按位置传递，用空格分隔，不加逗号。参数数量必须匹配，0.4.0 不支持参数默认值。

### 7.2 调用与作用域

`return` 立即结束当前函数并交回结果。不带表达式的 return 返回 Null。声明了返回类型后，返回其他类型会报错。

函数内部创建的变量通常只在该函数及可见内层作用域中使用。修改数字参数不会回写调用方的同名变量；需要结果时，优先通过 return 明确交回，而不是依赖外部同名变量。List 和 Map 是引用值，函数内修改容器内容会影响共享对象。

### 7.3 递归

函数可以调用自己，这叫递归；递归必须有能结束调用的基本条件。初学阶段先把参数、调用和返回值练熟，不必一开始就用递归解决所有问题。

### 7.4 闭包（先认识）

函数也可以作为值返回，并捕获定义时可见的环境，形成闭包。可运行示例在 16.3，那里会结合后端说明注意事项。

### 7.5 本章练习

1. 写函数 `max`，返回两个 Int 中较大的一个。
2. 写函数 `double`，再用 `double 6` 的结果调用一次 `add`。
3. 解释 `return` 与 `echo` 的区别：一个交回值，一个输出文字。

## 8. 模块与项目结构

### 8.1 为什么拆模块

程序变大后，可以把通用函数放进单独文件。模块让主程序只关心“导入什么、调用什么”，不用把所有代码堆在一个文件里。

### 8.2 项目根、mynux.toml 与导入路径

建立一个 `module_demo` 文件夹，里面依次创建下面三个文件。`mynux.toml` 标记项目根目录：

<!-- example: 11_module_config -->
```toml
name = "module-demo"
```

`app/utils.mynux` 定义可公开使用的函数：

<!-- example: 11_module_utils -->
```mynux
module app.utils

pub let version "1.0"

pub function double x:Int returns:Int {
    return x * 2
}
```

`main.mynux` 导入并调用：

<!-- example: 11_module_main -->
```mynux
import app.utils

function main {
    echo "version:" $utils.version
    echo "double:" (utils.double 21)
}
```

在项目根目录执行：

```text
mynux run main.mynux
```

预期输出：

```text
version: 1.0
double: 42
```

`import app.utils` 对应项目根下的 `app/utils.mynux`，并把最后一段名字 `utils` 绑定到当前作用域。导入路径由 `import` 的点分名决定，文件内的 `module app.utils` 用于标明模块身份。

### 8.3 pub 与私有成员

只有带 `pub` 的成员可以导出。未加 `pub` 的函数、变量在导入方访问会报错。`import` 绑定的模块名和 `pub` 绑定一样是不可变的，不能被 `set`。

### 8.4 模块初始化与循环导入

模块顶层只在第一次导入时执行一次，之后使用缓存；模块的 `pub let` 是实时读取的，模块函数修改它后，导入方读到新值。循环导入会报错并给出导入链。含 import 的程序使用 `run`；VM 不承担完整模块系统，native 遇到不支持的模块时会回退 run。

### 8.5 一个最小工程的目录结构

一个带模块的小工程通常长成这样：

```text
my-project/
├── mynux.toml        # 项目根标记
├── main.mynux        # 入口
├── app/
│   └── utils.mynux   # 可复用模块
├── examples/         # 示例脚本
└── tests/            # 自己的测试脚本
```

依赖边界原则：入口只导入自己需要的模块；模块之间单向依赖，避免互相引用；通用工具放独立模块，不要在入口文件里堆积全部逻辑。

### 8.6 本章练习

1. 在 utils 中新增公开函数 `triple`，让 main 输出 `triple 5` 的结果。
2. 删除 double 前的 `pub`，观察主程序为何不能再访问它，然后恢复。
3. 解释项目根、`mynux.toml` 和点分导入路径的关系。

## 9. 文件与外部命令

### 9.1 读取与写入文本

先在学习目录新建 `notes.txt`，内容如下，空行也要保留：

```text
one

two
  
three
```

程序使用 `std.fs` 读文件，使用 `std.text` 清理每行空白：

<!-- example: 08_files -->
```mynux
import std.fs
import std.text

function count_nonempty path:Text returns:Int {
    let content fs.read_file "$path"
    let rows text.lines "$content"
    let count 0

    for row in rows {
        let cleaned (text.trim "$row")
        if cleaned != "" {
            set count count + 1
        }
    }
    return count
}

function main {
    let path "notes.txt"
    if (fs.exists "$path") {
        let result count_nonempty "$path"
        echo "nonempty:" $result
    } else {
        echo "missing:" $path
    }
}
```

预期输出：

```text
nonempty: 3
```

### 9.2 capture 与 run

外部命令可能失败。`capture` 在命令成功时返回去掉尾部换行的标准输出；命令非零退出时会抛出 CommandError。`run` 返回 ProcessResult，非零退出不会自动抛错，可以读取 `.code`、`.stdout`、`.stderr` 决定下一步。

| 需求 | 选择 |
|---|---|
| 只要成功输出，失败交给 catch | `capture` |
| 自己检查退出码与 stdout/stderr | `run` |
| 把成功输出嵌入命令参数 | `$()`，行为与 capture 同类 |

### 9.3 管道、重定向与通配符

<!-- example: 10_commands -->
```mynux
function main {
    let text capture printf "alpha\nbeta\n"
    echo "captured lines:" (text.lines)

    let count capture printf "alpha\nbeta\n" | grep "beta" | wc -l
    echo "matching lines:" $count

    printf "one\ntwo\n" > command-output.txt
    printf "three\n" >> command-output.txt
    let saved capture cat command-output.txt
    echo "saved:" $saved
}
```

预期输出：

```text
captured lines: ["alpha", "beta"]
matching lines: 1
saved: one
two
three
```

`>` 覆盖文件，`>>` 追加内容；`<` 是输入重定向，`2>` 分流 stderr。管道把左边命令的标准输出接到右边命令的标准输入，`capture` 捕获的是整条命令链的输出。未加引号的参数中，`*`、`?`、`[...]` 是通配符；引号关闭通配符展开。

### 9.4 后台任务

`process.spawn` 启动后台 Job，`job.wait` 等待完成并返回退出码，`job.status` 显示 `running`、`done` 或 `failed`。也可以用 `&` 把命令放到后台，再用 `last_job` 取得最近的 Job。后台任务适合非交互脚本，交互式作业控制（fg/bg/jobs）不在 0.4.0 内建范围。

### 9.5 command 与 shell 逃生口

`command` 强制按外部命令分派，绕过 Mynux 关键字、内建和用户函数；`shell` 把整段字符串交给系统 Shell。普通 Mynux 函数调用不需要它们。需要 here-doc、`$((...))`、Bash 控制流等 0.4.0 未内置的语法时，用 `shell` 保留原写法。

### 9.6 本章练习

1. 修改文件示例，让它统计空行数量。
2. 分别用一句话说明 capture 与 run 的非零退出行为。
3. 用 `>` 写入两行文字，再用 `>>` 追加一行，并读取结果。

### 9.6 `2>&1` 与输出重定向的顺序（Linux 兼容）

Mynux 支持 `2>`、`2>&1`，重定向严格按从左到右顺序生效（与 Linux `sh` 一致）：

- `command > out.txt 2>&1`：先把 stdout 指向 `out.txt`，再把 stderr 指向当前 stdout 所指向的位置，因此两者都写入 `out.txt`。
- `command 2>&1 > out.txt`：先把 stderr 指向当前 stdout（屏幕），再把 stdout 改到 `out.txt`，因此 stderr 仍输出到屏幕，只有 stdout 进文件。

管道默认只接 stdout（除非按书写顺序把 `2>&1` 放在管道前）；未找到外部命令统一返回 127。

## 10. 错误处理与退出码

### 10.1 可预料的失败：try / catch / throw

文件可能不存在，外部命令也可能失败。如果希望程序自己处理错误，使用 try/catch：

<!-- example: 09_exceptions -->
```mynux
function main {
    try {
        throw "演示错误"
    } catch error {
        echo "caught:" $error.message
        echo "code:" $error.code
    }

    let result run command false
    echo "process code:" $result.code
    echo "process stdout:[" $result.stdout "]"
}
```

预期输出：

```text
caught: 演示错误
code: 1
process code: 1
process stdout:[  ]
```

`try` 捕获块内抛出的运行时错误，`catch error` 把错误对象绑定为局部变量。`throw` 后面跟文本时，生成 code 为 1 的错误；重新抛出错误对象会保留原 message 和 code。`exit`、`break`、`continue`、`return` 是控制流，不是错误，try/catch 不会吞掉它们。

### 10.2 错误对象 message 与 code

被 catch 到的错误对象至少有两个字段：

- `message`：错误描述文本，包含错误类型前缀，例如 `TypeError: ...`、`CommandError: ...`。
- `code`：错误码。用户 `throw "文本"` 的 code 为 1；CommandError 的 code 是外部命令退出码，命令未找到时为 127；未捕获 TypeError 被 catch 到时，暴露给程序的 `error.code` 同样为 1。

注意：`error.code` 是错误对象内部携带的码，不等于进程退出码，两者不要混淆。

### 10.3 退出码对照表

未捕获错误时，进程退出码按错误类别区分（0.4.0 实测口径）：

| 情形 | 未捕获退出码 | 说明 |
|---|---|---|
| 被 try/catch 捕获，程序正常结束 | 0 | 捕获后不再向外抛错 |
| 未捕获 TypeError | 2 | 参数类型不匹配、返回类型不符等 |
| 语法/解析错误 | 2 | 词法、语法、嵌套超限等 |
| 未捕获普通 RuntimeError | 1 | 越界、负数参数、非法区间、除零、找不到模块、文件不存在等 |
| 未捕获 CommandError | 1 | 外部命令非零退出；命令自身退出码在 ProcessResult.code 中 |
| 命令未找到 | 127 | PATH 上找不到对应命令 |

不能笼统地写“所有标准库错误都是退出码 1”：类型类错误未捕获时是 2，普通运行时错误未捕获时是 1。`main` 返回 Int 或 `exit N` 时，退出码取低 8 位。外部命令自己的退出码保存在 `ProcessResult.code`，例如 grep 无匹配常返回 1，这不代表你的 Mynux 程序出错。

### 10.4 常见错误来源

- **TypeError**：类型不匹配、参数数量不对、除零、非 Bool 条件等。
- **CommandError**：`capture`、`$()` 或 `process.capture` 遇到非零退出码。
- **普通运行时错误**：下标越界、参数非法、文件或模块找不到等。
- **用户 throw 的错误**：按 message 和 code 读取。

### 10.5 本章练习

1. 写一个 try/catch，捕获一个除零错误，并在 catch 中输出 message。
2. 解释 `error.code` 与进程退出码的区别。
3. 用 `run` 调用一个不存在的命令，读取并输出它的 code。

## 11. 调试与排错

### 11.1 排错顺序

1. 保存文件，确认终端运行的是刚修改的文件。
2. 执行 `mynux check 文件`，先看第一个语法错误和行列号。
3. 再执行 `mynux run 文件`，保留完整 stdout、stderr 和退出码。
4. 缩小到最小复现，一次只改一个地方。
5. 外部命令问题检查 PATH、输入文件和退出码；模块问题检查项目根、路径、pub 和大小写。
6. 不要为了让输出“看起来通过”而随意修改预期结果。

### 11.2 读诊断信息：位置与调用栈

诊断信息通常先给错误消息，再给源码位置（行:列）和对应代码行，函数内报错还会带 `at function ...` 调用栈帧。读错误时先看第一行，再沿着文件与行号回到源代码。不要只看到“有调用栈”就认为是语言程序崩溃。

### 11.3 一个预期失败的例子

下面程序故意把 Text 传给需要 Int 的函数。它是排错示例，预期运行失败：

<!-- example: 13_type_error -->
```mynux
function double x:Int returns:Int {
    return x * 2
}

function main {
    echo (double "not-a-number")
}
```

`check` 可能通过，因为它不是完整静态类型检查器；`run` 会以退出码 2 报 TypeError，并给出参数名、所需类型、实际类型、源码行列和调用栈。

`check` 是静态契约检查，不是完整静态类型检查器。运行期可被 `try/catch` 捕获的类型不符（例如 `return "x"` 对 `returns:Int`）可能只产生警告，不改变退出码；E1204 未声明变量同样是警告。`check` 退出码非零的项在 `run` 一定以非零拒绝（或同语义报错）；运行期类型错误仍以实际执行为准。

#### 11.3.1 check 诊断码

`check` 的每条诊断带稳定错误码，格式 `错误[E1201] 缺少返回值: ...` 或 `警告[E1204] ...`，并用 `mynux explain E1201` 查含义与一行修复建议。错误级诊断使退出码为 2；警告级诊断（如 E1202、E1204）只输出提示，退出码仍为 0。

| 码 | 含义 |
|---|---|
| E1201 | 声明了返回类型，但函数体没有任何 return/exit/throw 终止语句 |
| E1202 | return 的字面量类型与声明不符（警告，不影响退出码） |
| E1203 | await 出现在非 async 函数体内（入口 main 天然允许 await） |
| E1204 | 命令参数或字符串插值里的 `$name` 未声明（**警告**，不改变退出码；运行时展开为空串；`check` 仍提示拼写风险） |
| E1205 | import 的模块在源码树/主文件目录/vendor 中都不存在 |
| E1206 | `main` 有多个参数，或仅有的一个参数不是 `List` |
| E1207 | 同一作用域内重复声明变量/函数/类 |
| E1208 | 对 const 绑定执行 set |
| E1209 | 泛型调用的类型实参个数与声明不一致 |
| E1210 | 泛型签名引用了未知类型名 |
| E1211 | 同一类型参数在不同位置推断出冲突的字面量类型 |
| E1212 | 返回值引用了函数体内的局部变量，可能逃逸（--strict-borrow） |
| E1213 | 闭包捕获的局部变量在闭包定义后被重新赋值（--strict-borrow） |

### 11.4 后端相关问题

- `vm` 执行纯语言子集，有执行步数上限，默认 1000 万步，可用 `mynux vm --max-steps N` 调整；超限以退出码 1 结束并提示可能存在死循环。`vm` 不承担完整模块系统和全部标准库。
- `native` 是有限纯计算 JIT，遇到不支持的程序会回退 run；带 `--explain` 可以在 stderr 看到命中 JIT 或回退原因。不要把回退结果误报成机器码命中。
- 含 import、文件读写、外部命令的程序，直接用 `run`。

### 11.5 常见问题对照表

| 现象 | 优先检查 |
|---|---|
| `echo x` 输出字母 x | 命令参数读变量应写 `$x` |
| `echo $x` 为空 | x 是否已定义、拼写和作用域是否正确 |
| `if count` 报类型错误 | 条件必须是 Bool，例如 `count != 0` |
| `1 + "2"` 报错 | 不要依赖数字与文本隐式转换 |
| Windows 找不到 sh/mkdir/sleep | 使用 `mynux.cmd`，完整保留 `bin\posix` |
| check 通过但运行失败 | 检查运行时类型、参数、字段、文件和外部命令 |
| 模块找不到 | 检查 `mynux.toml`、文件路径、pub、大小写 |
| VM 不支持 import/命令管道 | 改用 `run` |
| native 结果正确但包含模块或命令 | 可能已回退 run，不代表这些功能被编译成机器码 |
| capture 失败但终端没有重复 stderr | 在 catch 中读取错误，或改用 run 查看 ProcessResult |
| 嵌套几百层括号后报错 | 解析层有 512 层嵌套上限，超过会报语法错误，请拆分表达式 |

## 12. 面向对象

### 12.1 类、字段、构造器与方法

如果“用户”同时有名字、年龄和打招呼行为，可以用类把它们组织起来。字段保存数据，构造器初始化对象，方法描述对象能执行的操作。

<!-- example: 12_classes -->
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

    method add_age n:Int returns:Int {
        set self.age self.age + n
        return self.age
    }
}

enum Color { Red Green Blue }

function main {
    let user User "Mynux" 1
    echo (user.greet)
    echo "new age:" (user.add_age 2)

    let color Color.Red
    match color {
        case Color.Red { echo "color:red" }
        default { echo "color:other" }
    }
}
```

预期输出：

```text
Hello, Mynux
new age: 3
color:red
```

`self` 表示当前对象。类名本身像构造命令一样使用：`User "Mynux" 1`。声明字段后，构造器要初始化全部字段；不能随意添加未声明字段。

### 12.2 枚举与 match

Color 只有 Red、Green、Blue 三个变体。枚举值显示为 `Color.Red`，相等比较同时看枚举名和变体名。0.4.0 不支持 `Red(值)` 这种关联值枚举。

### 12.3 接口、继承与 implements

接口规定一组方法要求；继承让子类复用和扩展父类。父类必须先定义，类只能单继承，但可以实现多个接口。

<!-- example: 12b_inheritance -->
```mynux
interface Named {
    method name returns:Text
}

interface Speaker extends Named {
    method speak words:Text returns:Text
}

class Animal {
    field name Text

    constructor name:Text {
        set self.name name
    }

    method name returns:Text {
        return self.name
    }
}

class Dog extends Animal implements Speaker {
    method speak words:Text returns:Text {
        return words + "!"
    }
}

function main {
    let dog Dog "豆豆"
    echo "name:" (dog.name)
    echo "speak:" (dog.speak "你好")
}
```

预期输出：

```text
name: 豆豆
speak: 你好!
```

### 12.4 尚未实现的面向对象能力

- **super**：0.5.0 在 `run` 后端已支持在子类方法内通过 `super.方法(...)` 调用父类方法（含跨文件继承场景）；不支持把裸 `super` 单独作为表达式使用，裸写会给出友好语法错误。VM 后端不支持跨文件继承路径。不要按其他语言的习惯自行发明父类调用语法。
- **类型别名**：`type Age Int` 只是透明别名，不会创建新值或执行转换。
- 关联值枚举与泛型在 0.5.0 已实现（关联值枚举在 `run` 后端可用；泛型为擦除式），具体语法与后端限制见第 17 章。

### 12.5 本章练习

1. 给 User 增加 `level Int` 字段，并在构造器中初始化。
2. 给 Color 增加 Yellow，再增加一个 case。
3. 解释字段、构造器、方法分别负责什么。

## 13. 标准库

### 13.1 模块一览

0.4.0 内建标准模块有 8 个：`fs`、`text`、`collections`、`json`、`process`、`math`、`time`、`random`。导入写法是 `import std.text`，之后用短名调用。新后端（VM/native）没有接入全部标准库函数；含标准库调用的程序默认用 `run`。

`std.regex`、`std.csv`、`std.net`、`std.crawl` 在 0.5.0 中均已实现：在 `run` 与 `vm` 后端可用；native 遇到它们会自动回退 `run`。API 与示例见 17.8、17.3，不在本节正文教程展开。

#### 脚本参数（argv）

`mynux run f.mynux a b c` 中 `f.mynux` 之后的 `a b c` 全部是**脚本参数**：即便以 `-` 开头（`--verbose`、`-x`）也不会被 CLI 当成选项，唯一例外是写在文件**之前**的 `--max-steps`。三个后端（`run`/`vm`/`native`）的 argv 语义完全一致。

脚本里有三种读法，内容相同：

| 形式 | 类型 | 说明 |
|---|---|---|
| `$args`（只读全局） | List[Text] | 完整参数列表；无参数时是空 List（不是未定义变量） |
| `$1` … `$9` | Text | 第 1..9 个参数；缺省展开为空串（不报错） |
| `$@` | List[Text] | 与 `$args` 相同 |
| `$#` | Int | 参数个数 |
| `$0` | Text | 程序名（`run`/`vm` 报脚本路径） |
| `function main argv:List { ... }` | List[Text] | 入口 `main` 声明 1 个形参时自动传入参数列表；声明 0 个则不传 |

```
# f.mynux
import std.collections
function main {
    echo "n:" $#
    echo "all:" $args
    for a in $args {
        echo "arg:" $a
    }
}
```

```
$ mynux run f.mynux alpha "two words"
n: 2
all: ["alpha", "two words"]
arg: alpha
arg: two words
```

`$args` 是只读绑定（`const` 语义），`set args ...` 报"不能修改不可变绑定 'args'"。可用 `let mine $args` 复制一份再改动。参数原样透传、不会被再次拆词：`"two words"` 始终是单个元素。

### 13.2 std.fs

| 功能 | 常用写法 |
|---|---|
| 读取 UTF-8 文本 | `fs.read_file $path`；文件是二进制时报错并提示改用 `fs.read_bytes` |
| 读取原始字节 | `fs.read_bytes $path` → Bytes；`collections.len` 得字节数，`collections.get` 取单字节 |
| 覆盖写文本 | `fs.write_file $path $content` |
| 写入原始字节 | `fs.write_bytes $path $bytes`；接受 Bytes、`List[Int]`（0..=255）或 Text（按 UTF-8 编码） |
| 追加文本 | `fs.append_file $path $content` |
| 判断存在 | `fs.exists $path` |
| 列出排序后的目录项 | `fs.list_dir $path` |
| 递归创建目录 | `fs.mkdir $path` |
| 删除文件或递归目录 | `fs.remove $path`，严格：不存在即报错 |
| 存在才删除 | `fs.remove_if_exists $path` → Bool（删掉了 true，本来就没有 false） |
| 当前工作目录 | `fs.cwd` |

### 13.3 std.text

| 功能 | 常用写法 | 失败说明 |
|---|---|---|
| 按行拆分 | `text.lines $s` 或 `s.lines` | — |
| 按分隔符拆分 | `text.split $s $sep` | — |
| 去首尾空白 | `text.trim $s` | — |
| 拼接列表 | `text.join $list $sep` 或 `list.join $sep` | — |
| 大小写转换 | `text.lower $s`、`text.upper $s` | — |
| 子串判断 | `text.contains $s $needle` | — |
| 全部替换 | `text.replace $s $old $new` | — |
| 字符长度 | `text.len $s` | — |
| Int 转 Text | `text.from_int $x` | 参数不是 Int → TypeError（未捕获退出码 2） |
| Float 转 Text | `text.from_float $x` | 参数不是 Float → TypeError（退出码 2） |
| Bool 转 Text | `text.from_bool $x` | 参数不是 Bool → TypeError（退出码 2） |
| Text 转 Int | `text.to_int $s` | 非法输入/溢出 → RuntimeError（退出码 1），**不会**静默变 0 |
| Text 转 Float | `text.to_float $s` | 非法输入 → RuntimeError（退出码 1） |
| 按字符切片 | `text.slice $s $start $end` | 越界自动截断，不报错 |
| 取第 i 个字符 | `text.char_at $s $i` | 越界返回 null |
| 前缀/后缀判断 | `text.startswith $s $p`、`text.endswith $s $x` | — |
| 首次出现位置 | `text.index_of $s $needle` | 不存在返回 -1 |
| 重复 | `text.repeat $s $n` | `n < 0` 或结果超 64 MiB → RuntimeError（退出码 1） |
| 左右填充 | `text.pad_left $s $width $fill`、`text.pad_right ...` | `fill` 为空 → RuntimeError（退出码 1） |

三个 `from_*` 不做字符串解析，也不做隐式数值转换：`from_int` 不接受 Float，`from_float` 不接受 Int，`from_bool` 不接受 Int/Float/Text。

`to_int` / `to_float` 接受前后空白与（整数）前导 `+`/`-` 号；`slice` / `char_at` / `index_of` 全部按**字符**（不是字节）计下标，负下标从尾部数，因此对中文等非 ASCII 文本同样正确。

### 13.4 std.collections

| 功能 | 常用写法 | 失败说明 |
|---|---|---|
| 创建 List | `collections.list a b c` | — |
| 创建 Map | `collections.map k1 v1 k2 v2` | 键为 Text |
| 半开整数范围 | `collections.range stop` 或 `collections.range start stop` | 范围过大报错 |
| 长度 | `collections.len $value` | — |
| 键或值列表 | `collections.keys $map`、`collections.values $map` | — |
| 键存在性 | `collections.has $map $key` | — |
| 安全读取 | `collections.get $container $key`，可带第三个默认值 | 缺键/越界返回 Null 或默认值 |
| 原地写入 | `collections.set $container $key $value` | List 下标越界报错 |
| 末尾增删 | `collections.push $list $value`、`collections.pop $list` | pop 返回取出的元素 |
| 去重 | `collections.unique $list` | — |
| 排序（稳定，返回新列表） | `collections.sort $list` | 非 List、元素类型不一致、元素为 Bool/Float/Map 等 → TypeError |
| 反转（返回新列表） | `collections.reverse $list` | 非 List → TypeError |
| 切片 `[start, end)`（返回新列表） | `collections.slice $list $start $end` | 非 List/参数非 Int → TypeError；范围越界 → RuntimeError（退出码 1） |

`sort` 只支持全 Int 或全 Text 的同类型列表，Int 按数值、Text 按字典序；相等元素保持原相对顺序。`slice` 不做越界截断，`start < 0`、`end < 0`、`start > end`、`end > 列表长度` 都属于越界。

### 13.5 std.math

| 功能 | 写法 | 成功语义 | 失败说明 |
|---|---|---|---|
| 绝对值 | `math.abs $x` | Int 返回 Int，Float 返回 Float | 既非 Int 也非 Float → TypeError |
| 较大者 | `math.max a b` | 同类型取较大者 | Int 与 Float 混排 → TypeError；非数值 → TypeError |
| 较小者 | `math.min a b` | 同类型取较小者 | 同 max |
| 平方根 | `math.sqrt $x` | 非负数值返回 Float | 既非 Int/Float → TypeError；负数 → RuntimeError（退出码 1） |
| 向下取整 | `math.floor $x` | Int 原样返回；Float 向下取整为 Int | 既非 Int/Float → TypeError；结果超出 i64 范围 → RuntimeError（退出码 1） |
| 四舍五入 | `math.round $x` | Int 原样返回；Float 四舍五入为 Int（0.5 远离零） | 既非 Int/Float → TypeError；NaN/无穷/越界 → RuntimeError（退出码 1） |
| 幂 | `math.pow $base $exp` | 两个 Int → Int（i64 回绕）；任一侧 Float → Float | 整数指数为负 → RuntimeError（退出码 1，需要小数幂请先 `math.to_float`）；非数值 → TypeError |
| Int → Float | `math.to_float $x` | Int 转 Float，Float 原样 | 非 Int/Float → TypeError |
| Float → Int | `math.to_int $x` | 向零截断（`3.9` → `3`，`-3.9` → `-3`） | NaN/无穷/越界 → RuntimeError（退出码 1）；非 Int/Float → TypeError |

补充规则：

- `math.max` / `math.min` 不允许 Int 与 Float 隐式混合，必须两边同类型。
- 整数绝对值保留 i64 回绕语义：`i64::MIN` 的绝对值仍是 `i64::MIN`，不会 panic。
- `sqrt` 对负数报“实数平方根不存在”；`floor` 对 NaN、正负无穷或超出 i64 范围的结果报越界错误，下界 `-2^63` 合法接受。

### 13.6 std.time

| 功能 | 写法 | 语义与失败 |
|---|---|---|
| 当前毫秒 | `time.now_ms` | 返回自 Unix 纪元起的毫秒数 Int；同一运行时实例内单调不减，即使系统时钟回拨也不小于上一次值 |
| 休眠 | `time.sleep_ms $ms` | 当前线程休眠指定毫秒后返回 Null；参数非 Int → TypeError；`ms < 0` → RuntimeError（退出码 1） |
| 格式化时间 | `time.format_ms $ms "%Y-%m-%d %H:%M:%S"` | 把 Unix 纪元毫秒按 UTC 格式化成 Text | 不支持的格式符或尾部孤立 `%` → RuntimeError（退出码 1）；参数非 Int → TypeError |

`format_ms` 支持的格式符：`%Y`（4 位年）、`%m`（月）、`%d`（日）、`%H`（时）、`%M`（分）、`%S`（秒）、`%f`（毫秒 3 位）、`%%`（百分号）。时间按 **UTC** 解释，不做时区换算；不引入任何时间库，civil 日期用整数算法从天数直接换算。

`now_ms` 不接受参数。系统时间获取异常时抛普通 RuntimeError。

### 13.7 std.random

| 功能 | 写法 | 语义与失败 |
|---|---|---|
| 设置种子 | `random.seed $n` | 用给定整数重置内部随机状态；相同种子产生相同序列；参数非 Int → TypeError |
| 区间随机整数 | `random.rand_int $min $max` | 闭区间 `[min, max]` 内均匀取整，两端都包含；`min == max` 恒等于该值；参数非 Int → TypeError；`min > max` → RuntimeError（退出码 1） |

随机数生成器是 SplitMix64，**不是密码学安全随机数**，不能用于密钥、令牌等敏感场景；只用于可复现测试和普通数值。未调用 `seed` 时使用固定默认种子，序列仍然可复现。

可运行示例：

<!-- example: std_time_random -->
```mynux
import std.time
import std.random

function main {
    let t1 time.now_ms
    time.sleep_ms 0
    let t2 time.now_ms
    echo "monotonic:" (t2 >= t1)

    random.seed 12345
    let a random.rand_int 1 100
    let b random.rand_int 1 100
    let c random.rand_int 1 100
    echo "seq:" $a $b $c

    random.seed 12345
    let d random.rand_int 1 100
    echo "replay:" $d
}
```

预期输出：

```text
monotonic: true
seq: 45 98 6
replay: 45
```

数学函数示例：

<!-- example: std_math -->
```mynux
import std.math

function main {
    echo "abs:" (math.abs (-12))
    echo "max:" (math.max 3 9)
    echo "min:" (math.min 3 9)
    echo "sqrt:" (math.sqrt 16)
    echo "floor:" (math.floor 3.7)
    echo "floor-neg:" (math.floor (-3.2))
}
```

预期输出：

```text
abs: 12
max: 9
min: 3
sqrt: 4.0
floor: 3
floor-neg: -4
```

### 13.8 std.json 与 std.process

`json.parse` 把 JSON 对象转为 Map、数组转为 List；`json.stringify` 生成 JSON 文本。非法 JSON、不支持的值或循环容器会报错。

`process.capture` 与 `process.run` 分别对应内建 `capture` 和 `run`；`process.spawn` 启动后台 Job。它们按 argv 启动程序，不经过系统 Shell；需要完整 Shell 语法时显式使用 `shell`。

### 13.9 尚未提供的库能力

0.5.0 已提供 `std.regex/csv/net/crawl`（`run` 与 `vm` 后端可用）、`mynux pkg` 包管理与 vendor `import`（`run` 端），以及内置 `mynux lsp`、`mynux debug`、`mynux prof` 工具。各工具与模块的具体后端边界见第 17 章。

## 14. 测试与工程化

### 14.1 写自己的测试

除了随附的固定集成测试，你可以在工程的 `tests/` 目录放自己的 `.mynux` 脚本。每个脚本聚焦一个行为：准备输入、调用功能、用 `echo` 输出可核对的结果，再对照预期。涉及文件写入的测试，用完后清理临时文件。

可以用 `run` 调用外部命令并检查 `code`，把外部行为也纳入自检；预期失败的场景，用 try/catch 包住并断言错误消息包含关键片段。

### 14.2 固定集成测试与空跑判定

`mynux test [tests_dir]` 运行固定集成测试：全部通过退出码 0；存在失败退出码 1；一项测试都没执行时打印“未执行任何测试”并以非零退出码结束，不会出现“0 通过 0 失败却返回成功”的假绿灯。不传目录时，按当前目录、可执行文件目录、`<prefix>/share/mynux/tests` 的顺序查找。

### 14.3 Git 基本流程

给 Mynux 工程做版本管理时，常规流程是：

1. 初始化仓库：`git init`。
2. 写好 `.gitignore`，排除临时文件、构建产物和本地日志。
3. 完成一个小改动后 `git add` 对应文件，再 `git commit -m "说明本次改动"`。
4. 需要对照历史时用 `git log`、`git diff`；不要把未核对的临时文件提交进仓库。

提交信息写清“改了什么、为什么改”，不写无意义的“更新代码”。

### 14.4 项目结构与依赖边界

- 入口文件只做参数解析、模块组装和流程调度；通用逻辑进模块。
- 模块单向依赖：上层可以导入下层，下层不要反向导入上层。
- 第三方或外部命令通过明确的命令边界调用，不在语言模块里假定外部环境一定存在某条命令。
- 路径、文件名、外部命令名集中放在显眼位置，避免散落在各处拼接。

### 14.5 代码规范

- 变量和函数名用能表达用途的名字，如 `total`、`user_name`、`file_path`。
- 同一代码块不重复声明同名变量；内层遮蔽要在代码说明中讲清。
- 函数参数和返回类型尽量写出标注；条件表达式必须是 Bool。
- 不在命令参数里写裸变量，需要取值时写 `$name`。
- 一段代码只做一件事，重复出现的逻辑抽成函数。
- 不在源码中保留注释掉的废弃代码；调试输出用完即删。

### 14.6 工程文档与日志

小工程至少保留三份说明：这个工程做什么、如何运行、测试结果是什么。日志用于记录运行过程和错误线索：先写时间或序号，再写级别（INFO/WARN/ERROR），最后写事件内容；需要落盘时用 `fs.write_file` / `fs.append_file`，不要把敏感信息写进日志。

### 14.7 本章练习

1. 为第 9 章的非空行统计函数补一个测试脚本，准备固定输入，断言非空行数。
2. 给自己的练习工程写一段 README：运行命令、输入文件、预期输出。
3. 列出你当前练习项目里哪些是入口逻辑、哪些可以拆成模块。

## 15. 综合项目：日志统计器

### 15.1 需求与拆分

我们要写一个程序，读取 `app.log`，统计：

- 总行数；
- 包含 `ERROR` 的行数；
- 包含 `WARN` 的行数；
- 去除首尾空白后为空的行数；
- 把统计结果写入 `report.json`，同时在屏幕显示。

准备 `app.log`：

```text
INFO start
WARN low disk
ERROR first

INFO retry
ERROR second
```

读取文件和按行拆分交给 `std.fs`、`std.text`；重复统计两种关键字，抽成 `count_matching` 函数；空行规则不同，单独写 `count_empty`；Map 保存报告字段，JSON 序列化结果。

### 15.2 完整程序

<!-- example: 14_log_project -->
```mynux
import std.fs
import std.text
import std.collections
import std.json

function count_matching rows:List needle:Text returns:Int {
    let total 0
    for raw in rows {
        let line (text.trim "$raw")
        if (text.contains "$line" "$needle") {
            set total total + 1
        }
    }
    return total
}

function count_empty rows:List returns:Int {
    let total 0
    for raw in rows {
        let line (text.trim "$raw")
        if line == "" {
            set total total + 1
        }
    }
    return total
}

function main {
    let path "app.log"
    if not (fs.exists "$path") {
        echo "missing:" $path
        return 0
    }

    let content fs.read_file "$path"
    let rows text.lines "$content"
    let total (collections.len $rows)
    let errors count_matching $rows "ERROR"
    let warnings count_matching $rows "WARN"
    let empty count_empty $rows

    let report collections.map "file" $path "total" $total "errors" $errors "warnings" $warnings "empty" $empty
    let encoded (json.stringify $report)
    fs.write_file "report.json" "$encoded"

    echo "total:" $total
    echo "errors:" $errors
    echo "warnings:" $warnings
    echo "empty:" $empty
    echo "report:" $encoded
}
```

### 15.3 运行与核对

```text
mynux check main.mynux
mynux run main.mynux
```

预期输出：

```text
total: 6
errors: 2
warnings: 1
empty: 1
report: {"file":"app.log","total":6,"errors":2,"warnings":1,"empty":1}
```

`report.json` 应保存与最后一行相同的 JSON。若结果不同，先检查输入文件是否完全一致，特别是空行和关键字大小写。

### 15.4 扩展练习

1. 增加 `INFO` 行统计，并加入 JSON 报告。
2. 把输出文件路径保存为变量，避免在程序中重复写文件名。
3. 增加一个函数，只统计既非空又包含指定关键字的行。
4. 思考：如果日志很大，当前“一次性读入全部文本”的方式有什么限制？0.4.0 没有提供流式读取接口时，不要虚构新的库函数。

## 16. 进阶：后端、闭包与从源码构建

性能量级提醒：默认 `run`（树遍历解释器）适合语义完整与脚本编排，在纯整数循环微基准上比优化后的 VM 慢，通常也比 CPython 慢一个数量级（历史 0.4 对照约 19–24 倍；0.5 对热路径优化后仍不改这一量级定位）。纯计算热点可尝试 `native` 或用 `mynux aot` 生成独立可执行文件。

### 16.1 三种执行后端

| 后端 | 当前适合用途 | 学习建议 |
|---|---|---|
| `run` | 完整语言、外部命令、模块、标准库、文件、类、闭包和异常 | 默认选择 |
| `vm` | 纯语言子集、字节码路径；模块和命令层仍用 run | 做后端对照时使用 |
| `native` | 可证明的 Int/Bool/有限 Text 纯计算 JIT | 用 run 对照结果，不把它当完整 AOT 编译器 |

native 是 JIT 执行入口，不会把脚本直接输出为独立 exe。遇到不支持的程序，它可能在副作用发生前回退 run；语法错误、编译错误和运行时错误仍应正常报告。VM/native 都不承担完整模块系统和全部标准库。

### 16.2 同一纯计算程序的三后端对照

<!-- example: 15_backend -->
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
    let count 0
    let value 2
    while value <= n {
        if (is_prime value) == 1 {
            set count count + 1
        }
        set value value + 1
    }
    return count
}

function main {
    let result (count_primes 1000)
    echo "primes:" $result
}
```

依次运行：

```text
mynux run prime.mynux
mynux vm prime.mynux
mynux native prime.mynux
```

三者都应输出：

```text
primes: 168
```

这个结果只说明同一纯计算示例一致，不代表所有 Mynux 程序都能进入 native 机器码路径。性能结论应查看工程详录和原始基准，不用单个示例推断完整语言性能。

### 16.3 闭包回顾

<!-- example: 15b_closure -->
```mynux
function makeAdder base:Int {
    function inner x:Int returns:Int {
        return base + x
    }
    return inner
}

function main {
    let add5 makeAdder 5
    echo "result:" (add5 10)
}
```

预期输出：

```text
result: 15
```

makeAdder 返回 inner，inner 继续使用 base。这种函数与环境一起形成的值叫闭包。含返回闭包的程序使用 `run`，不要假定所有后端都支持同样的闭包场景。

### 16.4 从源码构建（可选）

只有修改语言源码、重新构建或运行 Rust workspace 测试时才需要 Rust：

```text
cargo build --release --workspace
cargo test --workspace
```

Windows 可使用 `build-windows.ps1`，Linux 使用 `build-linux.sh`。Windows GNU 工具链还需要现代 MinGW 链接环境。普通使用者优先选择发布包。

### 16.5 0.4.0 尚未实现的能力

以下能力在 0.4.0 稳定线中没有实现，不要按它们写代码，也不要在 AI 提示词中假定它们可用：

- **异步**：没有 `async` 异步函数、`await` 协程。
- **泛型**：没有 `List<Int>` 这类泛型类型参数。
- **借用检查**：没有 Rust 式借用检查器；容器按共享引用处理。
- 完整 AOT 编译、完整 native 容器/对象尚未提供；调试器、profiler、LSP 尚未提供。
- **自举（self-hosting，用 Mynux 写 Mynux 自身工具链）是官方非目标**：用户 2026-12-24 决定，0.5 及以后均不做，编译器/运行时保留 Rust 底座；不要把自举当作待补能力。原则：自举只有在确实带来可证明优势时才值得考虑，若拖慢性能则无必要；当前不列为缺口，未证明收益前不重新引入，资源集中在性能、功能、标准库、安装与测试。

0.5.0 历史版能力与后端边界记录于第 17 章；0.6 当前核验状态见第 18.0 节。

更详细的实现原因、性能口径和测试证据见《Mynux语言设计实现与优化详录》。接续开发先看《Mynux实时进度与续作交接》。

## 17. 0.5.0 能力边界与新增能力说明

> 本章记录 0.5.0 历史版能力与当时的后端边界。0.5.0 在 Windows 与 Kali Linux 上的 `mynux test` 曾为 **150 通过 / 0 失败 / 0 跳过**，Rust workspace 全量测试双端 0 失败，独立对抗套件 66/66 通过；这些结果不代表 0.6 当前候选已复验。

### 17.1 工程与测试基线

| 项 | 0.4.0 稳定回退线 | 0.5.0 历史发布版 |
|---|---|---|
| 工程路径 | `D:\engineering\Mynux-0.4-stable` | `D:\engineering\Mynux-0.5` |
| 版本 | `mynux 0.4.0` | `mynux 0.5.0` |
| 固定集成测试 | 101/0/0 | **150/0/0**（含全部 0.4 基线与 0.5 新增特性） |

自定义测试约定：`mynux test [tests_dir]` 会扫描 `tests_dir` 下的 `golden/`、`vm/`、`native/`、`regression/` 子目录。若一项测试都没找到，会打印“未执行任何测试”并以非零码退出（不会假绿灯）。自定义 golden 用例格式：源文件 `名字.mynux`，同目录同名 `.stdout` 为精确期望 stdout；可选 `.exit` 指定期望退出码（默认 0）、`.stderr` 指定精确 stderr、`.stderr_contains` 指定 stderr 必须包含的片段。

### 17.2 新增能力与后端支持矩阵

| 能力 | 语法 / API / 命令 | 后端支持与边界 |
|---|---|---|
| 擦除式泛型 | `function f<T>(x:T) returns:T`（括号形式是空格参数列表的别名）或命令式调用 `f<T> x` | `run`/`vm`/`native` 均支持；静态检查参数个数与未闭合尖括号；运行期擦除，不做类型特化 |
| 泛型类字段 | `class Box<T> { field value T }` + `Box<Int>(10)` | 字段/形参/返回类型/`let x:T` 标注若命名类型参数，运行期一律擦除，三后端同值 |
| 下标访问 | `$list[0]`、`$text[0]`、`$map[0]` | 越界显式错误（rc=1）；VM 与 native 一致（native 不支持时回退 run） |
| 入口检查 | 无 `main` 且只有声明 | 报“入口错误”rc=2；名字与 `main` 编辑距离 1-2 时提示疑似拼写错误。空文件仍是合法 no-op |
| 默认 check 的捕获面 | `mynux check file...` | 缺少返回路径、await 上下文、未声明 `$var`、缺失 import、main 多于一个参数或单参数非 List、重复声明、const 重赋值；逐条带 E12xx 码 |
| `async` / `await` | `async function`；`await expr`；`f.cancel()` / `async_cancel f` | **仅 `run`**：单线程 FIFO 协作调度，支持取消与异常传播（非多核并行）。`vm` 编译期明确拒绝 rc=2；`native` 不在机器码内执行 async（回退或拒绝） |
| 关联值枚举 | `enum Result { Ok(v) Err(msg) }`；`match` `case Result.Ok(n)` | **仅 `run`**：支持构造、解构、相等比较、嵌套容器；`vm` 值模型不支持 payload |
| `extends` / `super` / 跨文件继承 | `class Sub extends Base` 或 `import app.mod` 后 `extends mod.Base`；`super.方法(...)` | **`run`**（含跨文件模块前缀继承与单文件 `super` 链）；裸 `super` 报错；`vm` 不支持跨文件继承 |
| 借用检查 | `mynux check --strict-borrow` | 静态检查，默认关闭；检查常量重赋值、借用逃逸、闭包捕获重赋值，命中 rc=2 |
| 扩展标准库 | `text.from_int`、`collections.sort/reverse/slice`、`std.math/time/random` | 见 13 章；`text`/`collections` 扩展在 `run` 与 `vm` 可用，`math` 在 `vm` 亦可用，`time/random` 在 `vm` 未接入（请用 `run`） |
| `std.regex` / `std.csv` / `std.net` | `import std.regex` 等 | **`run` 与 `vm`** 均可用；`native` 自动回退 `run` |
| 爬虫 `std.crawl` 与 `mynux crawl` | 见 17.8；`mynux crawl fetch <url>` 或 `mynux crawl <url> --max-pages N` | `std.crawl` 在 `run` 与 `vm` 可用；CLI 支持单页与多页抓取；不支持 brotli、GBK/UTF-16、JS 渲染 |
| 包管理 `mynux pkg` 与 vendor import | 见 17.9；`import` 搜索 `vendor/` | CLI 全子命令可用；语言 `import` 搜索 `vendor/`（`run` 端已测）；registry 支持本地/`file://`/`http://`，不支持 `https://` registry 下载 |
| 独立 AOT | `mynux aot <src.mynux> -o <out.exe>`（可加 `--max-steps N`） | 生成**不含解释器**的独立 PE32+（Win）/ 静态 ELF64（Linux）机器码。仅支持 Int/Bool/有限 Text 纯计算子集（支持函数调用、递归、算术与比较、Bool 输出）。容器、对象、异常、GC、import、外部命令**不支持**，超集构建期拒绝（rc=1）不留文件。运行时支持 512 深度守卫（rc=1）、步数上限（rc=1）、除零（rc=1）与类型错误（rc=2）。**体积上限提醒**：当前预留 `.text` 代码窗口为 4KB，过大函数体编译会触发内部断言退出 101（未产出文件），大程序暂不建议用 AOT |
| LSP / 调试器 / Profiler | `mynux lsp` / `mynux debug` / `mynux prof` | 见 17.10 |

### 17.3 数组（List）与元组（Tuple）的真实写法（0.5 历史口径，0.6 已部分更新）

- **数组能力（List）已内置**，支持增、删、改、查、排序、切片、遍历。0.6 起支持下标访问（见 3.3.1），0.5 时代的以下约束已失效：
  - 创建：`collections.list 3 1 2`（仍不支持 `let a [1, 2, 3]` 方括号字面量）；
  - 读取元素：`collections.get $xs 0`，或 **0.6 下标** `$xs[0]`（越界报错，不再返回 Null）；
  - 修改元素：`collections.set $xs 0 99`（List 下标越界会报错）；
  - 追加与弹出：`collections.push $xs 9`、`collections.pop $xs`；
  - 长度/切片/排序：`collections.len $xs`、`collections.slice $xs 0 2`、`collections.sort $xs`（返回新列表）。
- **元组（Tuple）目前未作为独立类型提供**：不要写 `let t (1, 2)`（括号内会被当成命令调用）。需要固定一组多值时，请用 List（`collections.list a b`）或带键名的 Map（`collections.map "x" 1 "y" 2`）。

### 17.4 源码打包工具对 Python 的说明

- 安装后的 Mynux（`mynux.exe`、`mynux`）执行 `.mynux` 脚本，以及运行已生成的 `.run` 安装器，都不需要 Python（语言本体为纯 Rust）。
- 从源码构建发布包时，运行 `package-release.py` 或 `installer/linux/build_oneclick.py` 等打包 helper 需要 Python 3.10+；运行 `independent-tests/run_adversarial.py` 对抗测试也需要 Python 3.10+（脚本只在 `127.0.0.1` 启动临时本地 HTTP 服务器，不访问外网）。Rust 编译本身可用 `cargo build --release --workspace --offline` 完成，不依赖 Python。

### 17.7 0.5 语义契约参考与当前边界

> 以下内容保留前端/静态层规则，来源 `docs/next/阻断修复-前端.md`，并已纳入 0.6 最终全量验收。`main` 可无参或带一个 `List` 参数；`check` 对其他参数形态报 E1206。native 对带参入口会拒绝并回退 `run`，该路径已回归。

**顶层裸赋值（命令层规则，P0-05 仲裁口径）**

- `=` 两侧有无空白不改变 token 切分；`x=1` 与 `x = 1` 的 token 流相同。
- **glued** `NAME=value`（`=` 两侧无空白，如 `x=1`、`X=hello`）：保留 POSIX shell 环境变量前缀语义，解析为环境前缀阶段；`X=hello; echo $X` 输出 `hello`，后续 `echo $X` 可读；**不**产生可被 `$x` 读取的 Mynux Text 变量绑定。
- **spaced** `x = 1`：按命令 `x` + argv `=` `1` 分派；命令未找到时 run/native rc=127；**不得**解释成语言赋值，也不静默绑定 Text 变量。
- `check` 对两种形式均视为合法命令语句，rc=0；VM 既有边界是编译期拒绝外部命令/内建/管道/重定向，故在 VM 中 `x=1`/`x = 1` 按该边界 rc=2，不属于解析分叉。

**关键字规则（P0-06）**

- `let`/`const`/`set` 绑定名、参数名、字段名、方法名、match 绑定名，以及函数/类/接口/枚举/类型别名名位置，不得使用语言关键字；`self` 作为 `set self.name ...` 接收器保持合法，仅裸 `self` 作目标名时拒绝。
- 声明名位置的关键字拒绝是 **fatal**：不被 `try_declaration` 回退吞成原始命令行（`function if {}`、`class if {}` 等均 rc=2，span 指向 `if`）。

**嵌套深度（P0-01/02）**

- 括号嵌套深度硬上限 **512 层**：512 层以内存活，513 层及以上在溢出前 fatal 报“嵌套过深（超过 512 层）”；长左结合链（加法/调用/成员访问）在 parse/check/AST drop 路径迭代化，20 万项链不栈溢出。

**静态返回检查（P0-03，`check` 模式）**

- 函数声明 `returns:Type` 但函数体（含嵌套 `if/for/while/match/try`）没有任何 `return` → 静态诊断“缺少返回值”，退出码 2。
- `return` 字面量静态可判类型与声明类型不符 → 静态诊断“返回类型不符”，退出码 2。仅对字面量（Int/Float/Bool/Text/Null）做静态比对；变量、成员访问、命令管道结果类型留待运行期/VM/native 判定。

### 17.8 `std.crawl` 语言 API（`run` 与 `vm` 可用）

> `import std.crawl` 已在 `run` 与 `vm` 后端接通并经测试验证；`mynux crawl` CLI 亦已实现（见 `mynux crawl --help`）；native 遇爬虫自动回退 `run`。契约见 `docs/next/爬虫引擎契约与验证.md`。

| 函数 | 语义 | 返回 |
|---|---|---|
| `fetch(url)` | 默认配置 GET | 结果 Map |
| `fetch_opts(url, opts)` | 带选项 GET/HEAD；`method/timeout_ms/connect_timeout_ms/max_body/user_agent/follow_redirects/max_redirects/danger_accept_invalid_certs/headers/max_attempts` | 结果 Map |
| `head(url)` | HEAD | 结果 Map |
| `title(html)` | 标题提取 | Text \| Null |
| `links(html, base_url)` | 链接绝对化 | List[Text] |
| `select(html, selector)` | 命中元素拼接文本 | List[Text] |
| `select_attr(html, selector, attr)` | 命中元素属性值 | List[Text] |
| `crawl(seeds, opts)` | 编排抓取；`max_concurrency/interval_ms/max_depth/same_host_only/max_pages` | List[记录 Map] |

传输/网络/TLS/超时错误收敛进结果 Map 的 `error`/`error_kind`，不抛异常；选择器解析错误、参数类型不符抛 `RuntimeError`/`TypeError`，可 `try/catch`。最小示例（取自 golden g56，本地 HTML 片段，不访问外网）：

```mynux
import std.crawl
import std.collections

function main {
    let html "<!doctype html><html><head><title>My Page</title></head><body><h1 class='head'>Hello</h1><a href='/x'>X</a><a href='https://example.com/y'>Y</a><p id='note'>Note text</p></body></html>"

    echo "title:" (crawl.title "$html")

    let links crawl.links "$html" "http://127.0.0.1:8080/root"
    echo "links:" $links

    let h1 crawl.select "$html" "h1"
    echo "h1:" $h1

    let note crawl.select "$html" "#note"
    echo "note:" $note

    let hrefs crawl.select_attr "$html" "a" "href"
    echo "hrefs:" $hrefs

    let opts collections.map "timeout_ms" 200 "max_attempts" 1 "user_agent" "mynux-g56/0.1"
    let res crawl.fetch_opts "http://127.0.0.1:1/" $opts
    echo "status:" $res.status
    echo "ok:" $res.ok
    echo "error-kind:" $res.error_kind

    try {
        crawl.select "$html" ""
    } catch e {
        echo "err-selector:" $e.message
    }
}
```

### 17.9 `mynux pkg` 命令参考

> 包管理 CLI 已接入 `mynuxc` 并真实调用 `mynux-package` 引擎。语言层 `import` 已支持搜索 `vendor/`（`run` 端）；`https://` 远端 registry 下载未支持（本地目录、`file://`、`http://` 可用）。

| 命令 | 位置参数 | 说明 |
|---|---|---|
| `mynux pkg add <name> [requirement]` | 包名；约束可省略（缺省 `*`） | 向 manifest 追加依赖并解析安装（历史 0.5 能力记录；0.6 状态见第 18.0 节） |
| `mynux pkg install` | 无 | 按 manifest 解析安装；`--locked` 严格按锁文件安装 |
| `mynux pkg verify` | 无 | 依据锁文件复核归档/文件哈希，检出篡改与孤儿 |
| `mynux pkg list` | 无 | 列出锁文件已锁定包及来源 |
| `mynux pkg remove <name>` | 包名 | 移除依赖、清理 vendor 残留与锁条目 |
| `mynux pkg prune` | 无 | 清理 manifest 不可达包目录与孤儿 vendor 目录 |
| `mynux pkg help` / `mynux pkg --help` | 无 | 打印子命令帮助 |

通用选项：`--registry <SPEC>` / `-r <SPEC>`（本地目录 / `file://` / `http://`；缺省环境变量 `MYNUX_REGISTRY`，再缺省项目内 `.mynux/registry`）；`--project <DIR>` / `-C <DIR>`（项目目录，缺省当前工作目录）；`--locked`；`--offline`（离线，缓存未命中即报错）。退出码：`0` 成功；`2` 用法/参数错误；`1` 包管理/校验/网络错误（缺失包、哈希不一致、归档不安全、离线未命中、注册表不可达等）。

### 17.10 内置工具：LSP / 调试器 / Profiler

> 现状：`mynux lsp`/`mynux debug`/`mynux prof` CLI 转发已交付。三者执行来源不同：LSP 为静态分析；调试器按契约使用 `mini_rt` 子集解释器；Profiler 采集真 runtime 执行事件（`RuntimeObserver`）。

- **LSP（`mynux-lsp`）**：`initialize`/`initialized`/`shutdown`/`exit`/`didOpen`/`didChange`/`didClose`/`documentSymbol`/`hover`；诊断直接复用 `mynux_parser::parse_program`，把 `ParseError` 映射为 LSP `Diagnostic`。未做增量同步、补全、跳转定义、引用查找、重命名、格式化等。
- **调试器（`mynux-dbg`）**：DAP 风格消息；`initialize`/`launch`/`setBreakpoints`/`configurationDone`/`continue`/`next`/`stepIn`/`stepOut`/`pause`/`stackTrace`/`scopes`/`variables`/`evaluate`/`disconnect`；停止事件 `stopped`（reason: breakpoint/step/entry/exited）。mini_rt 子集支持顶层函数、`let/const/set`、`if/while/for`、算术/比较/`and/or`、Text 拼接、`return/break/continue`；值类型仅 Null/Bool/Int/Text。类/对象/Map/List/Enum/`match`/`try`/`import`、方法调用、成员访问、命令替换、capture/run、外部命令、Float 不在子集内，遇到即 `ExecError`。
- **Profiler（`mynux-prof`）**：命令 `mynux-prof <file.mynux> [--json <out.json>]`；在真 runtime 上运行源程序并通过 `RuntimeObserver` 收集函数进入/退出与语句行事件，聚合调用次数、total/self 耗时、热点行，输出文本报告（`--json` 另写 JSON）。事件流来自真实 runtime 执行过程（VM 埋点未接）。

> 边界：协议为 LSP/DAP 子集，未通过官方客户端兼容性套件。调试器只能单步 mini_rt 子集（Null/Bool/Int/Text、函数、if/while/for、算术/比较/布尔运算、return/break/continue），遇到类/List/Map/import/外部命令会报不支持；只有 Profiler 的事件来自真 runtime。

## 附录 A. 练习参考答案

先独立完成题目，再看这里。答案不是唯一写法，但完整程序均已按同一版本核对。

### A.1 首课：中文问候

<!-- example: A01_hello -->
```mynux
function main {
    echo "你好，Mynux！"
}
```

如果运行时仍显示旧内容，先检查文件是否保存。删掉 `}` 后出现的语法错误属于预期现象，恢复即可。

### A.2 变量：面积与周长

<!-- example: A02_rectangle -->
```mynux
function main {
    let length 5
    let width 3
    let area length * width
    let perimeter (length + width) * 2

    echo "area:" $area
    echo "perimeter:" $perimeter
}
```

预期输出为 `area: 15` 和 `perimeter: 16`。面积使用乘法，周长先算长宽之和再乘 2。

### A.3 类型与条件：成绩分类

`2 + 3 * 4` 为 14，`(2 + 3) * 4` 为 20。`1 + "2"` 报错，因为 Int 和 Text 不会自动转换。

<!-- example: A03_grade -->
```mynux
function main {
    let score 86
    if score >= 90 {
        echo "优秀"
    } else if score >= 60 {
        echo "良好"
    } else {
        echo "继续努力"
    }
}
```

预期输出为 `良好`。把 score 改成 59 和 90，可以检查两个边界分支。

### A.4 循环：偶数求和

<!-- example: A04_even_sum -->
```mynux
function main {
    let value 2
    let sum 0
    while value <= 10 {
        set sum sum + value
        set value value + 2
    }
    echo "sum:" $sum
}
```

预期输出为 `sum: 30`。每轮增加 2，所以 value 最终超过 10，循环正常结束。

### A.5 容器：成绩与总分

<!-- example: A05_scores -->
```mynux
import std.collections

function main {
    let scores collections.map "math" 90 "linux" 95 "text" 88
    let total 0
    for subject in scores {
        let score collections.get $scores $subject
        set total total + score
        echo $subject $score
    }
    echo "total:" $total
}
```

预期依次输出三科及 `total: 273`。Map 循环变量是键，所以还要用 collections.get 读取成绩。

### A.6 函数：较大的数

<!-- example: A06_max -->
```mynux
function max a:Int b:Int returns:Int {
    if a >= b {
        return a
    }
    return b
}

function main {
    echo "max:" (max 7 12)
}
```

预期输出为 `max: 12`。return 把值交回调用处，echo 则负责把值显示出来。

### A.7 文件、命令与模块提示

统计空行时，把 `if cleaned != ""` 改成 `if cleaned == ""` 即可。capture 在非零退出时抛错，run 则把退出码放入 ProcessResult。

模块扩展 `triple` 的核心定义是 `pub function triple x:Int returns:Int { return x * 3 }`；主程序可调用 `(utils.triple 5)`。这是一段局部答案，放回第 8 章完整模块结构中使用。

### A.8 综合项目提示

增加 INFO 统计时，不需要复制整个 main，只需再调用一次 `count_matching $rows "INFO"`，保存到变量，并把它加入 Map。扩展前先运行原项目，确保每一次修改都能定位到具体原因。

## 附录 B. AI 生成与修改代码规范

本附录服务需要生成或修改 Mynux 代码的 AI，不参与前面的零基础学习顺序。

### B.1 生成代码前

- 明确目标是在写 Mynux 应用，还是修改语言本体。
- 默认以 `mynux run` 为完整语义后端；需要 VM/native 时单独核对支持范围。
- 确认系统、路径、启动方式、输入文件和外部命令环境。
- 不从 Python、Bash 或其他语言照搬括号调用、列表字面量、缩进块和隐式类型转换。

### B.2 最小提示词模板

```text
请为 Mynux 0.4.0 编写完整程序，默认使用 mynux run。
要求：命令参数读变量用 $name，表达式中直接写 name；
函数参数用 name:Type，调用参数用空格分隔；
给出完整文件、运行命令、输入文件和预期输出；
不使用泛型、async/await、关联值枚举、super；
所有完整示例实际运行并记录退出码。
```

### B.3 自检清单

- main 是否无参数或仅声明一个 `List` 参数，并只返回 Int/Null；带参 main 在 native 下应安全回退 run。
- 命令参数与表达式中的变量写法是否混淆。
- 函数参数数量、顺序、类型是否匹配。
- 条件是否为 Bool，Int/Float/Text 是否混算。
- Map 遍历是否把键误当值。
- capture 与 run 的非零行为是否选对。
- 模块是否有项目根、mynux.toml、正确路径和 pub。
- native 是否有 run 对照，是否把回退误报成机器码命中。
- 完整示例是否实际运行，而不是仅凭语法猜测。

### B.4 修改语言本体

先读《Mynux实时进度与续作交接》，再读工程详录、当前源码和最新原始日志。记录修改文件、最小复现、命令、stdout、stderr 和真实退出码；未运行的测试明确写“未验证”。不要为了通过测试而修改期望值掩盖语义差异。

## 附录 C. CLI 与标准库速查

### C.1 CLI

| 命令 | 用途 |
|---|---|
| `mynux --version` | 查看版本、构建与平台 |
| `mynux run [--max-steps N] file [脚本参数...]` | 完整 tree 后端执行；文件之后的参数全部作为脚本参数 |
| `mynux vm [--max-steps N] file [脚本参数...]` | 纯语言子集 VM 执行，默认 1000 万步上限 |
| `mynux native [--explain] file [脚本参数...]` | 有限纯计算 JIT，必要时回退 run |
| `mynux check file...` | 静态检查（不执行），可一次多个文件；错误退出 2、警告不影响退出码 |
| `mynux explain CODE` | 查看 check 诊断码（E1201..E1213）的含义与修复建议 |
| `mynux repl` | 交互会话，`:quit` 或 `:exit` 退出 |
| `mynux commands [file]` | 查看可见命令与符号 |
| `mynux which name` | 查看名字解析 |
| `mynux help [name]` | 查看内建或关键字帮助 |
| `mynux test [tests_dir]` | 运行固定集成测试 |

### C.2 标准库模块

| 模块 | 导出函数 |
|---|---|
| `std.fs` | read_file、read_bytes、write_file、write_bytes、append_file、exists、list_dir、mkdir、remove、remove_if_exists、cwd |
| `std.text` | lines、split、trim、join、lower、upper、contains、replace、len、from_int、from_float、from_bool、to_int、to_float、slice、char_at、startswith、endswith、index_of、repeat、pad_left、pad_right |
| `std.collections` | len、keys、values、has、get、set、push、pop、range、list、map、unique、sort、reverse、slice |
| `std.json` | parse、stringify |
| `std.process` | capture、run、spawn |
| `std.math` | abs、max、min、sqrt、floor、round、pow、to_float、to_int |
| `std.time` | now_ms、sleep_ms、format_ms |
| `std.random` | seed、rand_int |

各函数的参数类型、返回值和失败语义见第 13 章。除本表基础模块外，0.5.0 另有 `std.math`、`std.time`、`std.random`（见第 13 章）以及 `std.regex`、`std.csv`、`std.net`、`std.crawl`（在 `run` 与 `vm` 可用，详见第 17 章）。

## 附录 D. 能力边界与术语

### D.1 不要按未来功能写代码

0.5.0 已实现擦除式泛型、`async`/`await`（tree 协作调度）、关联值枚举与 `super`（run 端），但使用时必须遵守第 17 章的后端边界（例如 VM 不支持 import/async，native 不支持容器/异常且超集回退 run，AOT 仅支持纯计算子集）。

### D.2 常用术语

| 术语 | 本教程中的含义 |
|---|---|
| 程序 | 交给计算机执行的一组指令 |
| 变量 | 用名字保存和再次使用的数据 |
| 类型 | 数据的种类及其允许的运算 |
| 表达式 | 能算出一个值的写法，例如 `count + 1` |
| 命令 | 执行一个操作，可带参数，例如 `echo $name` |
| 函数 | 有名字、可重复调用的一段逻辑 |
| 参数 | 调用函数或命令时提供的数据 |
| 返回值 | 函数交回调用处的结果 |
| 作用域 | 某个名字在代码中的可见范围 |
| 后端 | 实际执行程序的实现路径，如 run、VM、native |
| 退出码 | 程序结束时交给操作系统的状态数字 |
| stdout/stderr | 标准输出与标准错误，两条不同的输出通道 |
| 栈 | 后进先出的数据组织方式 |
| 队列 | 先进先出的数据组织方式 |
| 闭包 | 携带定义时环境的函数值 |
| 稳定排序 | 排序后相等元素保持原来相对顺序 |

---

## 18. 0.6.0 的行为变更与新增能力（从 0.5 升级必读）

0.6.0 是 0.5.0 的加固版，不是新语言。本章记录迁移时需要关注的行为约定；0.6 已通过双端全量验收（见 18.0）。

### 18.0 当前验证状态（2026-12-28 定版）

用户报告建立的对抗基线为 **1 项 P0、17 项 P1、16 项 P2、1 项部分成立 P3**。全部 P0/P1/P2 均已修复并双端实跑；P3-01 已修复（`*` 选择器与空属性名诊断），P3-02 按完成顺序契约处理（调度器按任务完成顺序返回，行为确定且稳定，不改回种子顺序）。**0.6.0 已定版**，最终提交由 tag `0.6.0` 指向。

最终收尾轮用原始 fixture 再次复验时发现并关闭了 5540982 上的 4 项 P1 残留：P1-04（表达式双引号字符串未插值，已统一到共享插值语法）、P1-06（`f 1 (f 2)` 报参数个数错前 run 丢弃已产生的 stdout）、P1-07（链式下标/花括号链不完整）、P1-08（E1204 警告与 env 前缀作用域）；同时补齐 borrow/generics/static 遍历与模块内构造器定义文件归因。

- 定版源码：分支 `0.6` 的最终收尾提交（tag `0.6.0`）；双端验收证据见《总体大纲》第 12 节与《详录》第 11.4、B.6 节。
- **P0-01** native 带参 `main`：机器码生成前拒绝并安全回退 `run`；Windows native 37/37、backend parity 16/16。
- **P1 全部核销**：P1-13（跨模块函数与构造器错误归因到定义文件）、P1-14（check 端模块存在性大小写敏感扫描，与 run 收敛）、P1-15（`import demo-core.core` 连字符包名 + vendor 子模块短名声明）、P1-16（泛型类型实参个数 run/vm 编译期拒绝，与 check E1209 收敛）；此前已修 P1-01/02/03（双端平台分支）、P1-05（括号内 `$x` 拒绝）、P1-09~12（爬虫 RFC）、P1-17（裸变量实参）。P1-04/P1-06/P1-07/P1-08 在最终收尾轮重新修复并回归。
- **P2 全部核销**：P2-01/03/06/07/08/10/11/12/14/15/16 均有定向回归证据；P2-02/04/05/09/13 已修或按契约保留（见《详录》11.6 表）。
- 双端验收：Windows workspace **763 passed / 0 failed** + 固定集 **211/0/0** + check_consistency 6/6 + backend parity 28/28；Kali `cargo test --workspace --offline -j2` 全部通过 + 固定集 **211/0/0** + fmt 检查通过；双端 AOT CLI 9/9、native 37/37。爬虫仅 `real_https_smoke` 为显式 opt-in ignored。Windows Setup.exe 与 Linux .run/.deb 均完成隔离安装/解包验收。
- 已知语法边界（有意保留，见《详录》第 13 节）：`$name.json.gz` 复杂点后缀、动态 callable 相邻调用、pipefail、async 真并行、自举。

### 18.1 会改变 0.5 程序行为的改动

| # | 0.5 写法 | 0.5 实际行为 | 0.6 行为 | 你需要做什么 |
|---|---|---|---|---|
| 1 | `echo ((2 + 3) * 4)` | 报"括号没有闭合" | 输出 `20` | 无需改动——0.5 的报错是错的 |
| 2 | `let r (f 5 > out.txt)` | `out.txt` 被清空为 0 字节，`r` = 5 | 报错：括号内 `>` 语义有歧义 | 要做比较写 `((f 5 > x))`；要重定向把 `>` 移到括号外 |
| 3 | `$a[0]` / `$s[0]` | 原样输出 `[1, 2, 3][0]` / `hello[0]` | 取下标；越界报错 | 无需改动——0.5 的结果是错的 |
| 4 | `collections.map "k" false` | 得到文本 `"false"` | 得到 Bool `false` | 若曾靠字符串比较判断，改为布尔比较 |
| 5 | `super.speak words` | 把 `"words"` 这个字面量传进去 | 正常求值 `words` | 无需改动——0.5 的结果是错的 |
| 6 | `function id ...` | 机器上装了 `/usr/bin/id` 就报名字冲突 | 始终允许 | 无需改动；要调系统命令写 `command id` |
| 7 | 没有 `main`，或入口拼成 `mian` | 静默 rc=0，无任何输出 | 提示"疑似入口拼写错误"并以 rc=2 退出 | 若有意只写顶层语句，请显式加 `function main {}` |
| 8 | `exit "abc"` / `exit 1.5` | 打一行 TypeError，然后继续执行，rc=0 | 以 rc=2 终止 | 修正 `exit` 的参数类型 |
| 9 | `let b Box<Int>(10)` | `TypeError: 字段 'Box.value' 需要 T` | 正常擦除，可用 | 无需改动——0.5 不可用 |
| 10 | `while (read line) { ... }` | `read` 恒返回 null，`while` 报 TypeError；空行会提前结束循环 | `read line` 把行绑定到 `line` 并返回 Bool（true=读到一行，false=EOF）；空行得到 `""` 且返回 true | 现在可以正常写按行循环 |
| 11 | `mynux run f.mynux a b` | `a b` 被静默丢弃 | 作为位置参数传给脚本，见 18.2 | 无需改动 |
| 12 | `echo hi > /dev/null`（Windows） | 报"无法写入 'C:\dev\null'" | 正常工作 | 无需改动 |
| 13 | 中文控制台输出、`cmd /c echo 中文` 的捕获（Windows） | 乱码 | 正常显示 | 无需改动 |
| 14 | `mynux check` 对合法程序报错 | 接口方法签名、`main` 内 `await`、`exit` 函数被误报；未定义变量、缺失模块被漏检 | 与 `run` 一致 | 删掉为绕过 `check` 而写的临时写法 |
| 15 | 函数体内有语法错误 | 只报一条指向 `function main {` 的假错误 | 直接报真实出错位置 | 无需改动 |
| 16 | `function f<T>(x:T) returns:T` | 语法错误（只有 `function f<T> x:T` 能过） | 两种写法都可以 | 无需改动 |
| 17 | `myid<Int> 123` | 被当输入重定向，去找名为 `Int` 的文件 | 按泛型调用解析 | 无需改动——0.5 不可用 |
| 18 | 表达式双引号字符串中的 `$name` / `${name}` | 保持字面，不插值 | 与命令参数共享插值语法；`\n` 等仍按语言字符串解码 | 要输出字面 `$` 写 `\$` 或用单引号；`"cost $5"` 里的 `$5` 现在按位置参数读取（无参数时为空） |
| 19 | `$m[0][1]` / `${m[0][1]}` | 第二个括号被拼成字面文本；非引号花括号链词法失败 | 链式下标逐级取值；非容器继续下标报 TypeError；紧邻后缀仍属同一词 | 旧代码若依赖字面 `[0]`，改写为字符串 |
| 20 | `check` 将未声明 `$name` 报 E1204 错误；`x=1 echo hi` 的 `x` 被错误登记 | E1204 改为警告（不影响退出码）；命令前缀不污染作用域；standalone `x=1` 才会对后续可见 | 若脚本靠 `check` 退出码拦截拼写错误，改为检查 stderr 的 E1204 警告 |
| 21 | `f 1 (f 2)` 在 run 丢弃嵌套调用已打印的 `2`，vm 保留 | 三后端均保留错误前 stdout：先输出 `2`，再报参数个数错 rc=1 | 无——旧行为是输出丢失 |
| 22 | 模块内构造器报错指向调用方文件 | 构造器帧与执行区间切到类定义文件 | 无——旧行为是诊断错位 |

### 18.2 命令行参数

0.6 的脚本可通过全局变量、位置参数或入口 List 参数读取命令行参数；这三种是等价的读取方式，入口参数支持以 run/vm 读取 argv，但 native 对带参 main 会在编译期拒绝并回退 run：

```mynux
# 1) 只读全局 List
function main {
  echo (collections.len $args)
}

# 2) shell 风格位置参数（命令参数位置）
function main {
  echo "第一个参数：$1"
  echo "全部参数：$@"
  echo "参数个数：$#"
}

# 3) 入口函数接收
function main args:List {
  echo (collections.len $args)
}
```

调用：`mynux run script.mynux a "b c"` —— `"b c"` 作为**一个**参数传入，空字符串参数也原样保留。CLI 将文件后的参数传给脚本；`main args:List` 在 run/vm 接收参数列表。native 带参 main 在编译期拒绝机器码生成并安全回退 run；run/vm/native 输出与退出码一致，已回归。

### 18.3 新增标准库函数

**文本**（`std.text`）：

| 函数 | 说明 |
|---|---|
| `text.to_int s` | 文本转整数；非法输入**报错**，不静默返回 0。接受前后空格与正负号 |
| `text.to_float s` | 文本转浮点 |
| `text.slice s start end` | 子串，`end` 不含；负索引从末尾算；越界自动夹紧 |
| `text.char_at s i` | 取第 i 个字符（这才是 `$s[0]` 原本应该做的事） |
| `text.startswith s p` / `text.endswith s p` | 前后缀判断 |
| `text.index_of s needle` | 首次出现位置，不存在返回 `-1` |
| `text.repeat s n` | 重复 |
| `text.pad_left s width fill` / `text.pad_right s width fill` | 补位对齐 |

**文件**（`std.fs`）：

| 函数 | 说明 |
|---|---|
| `fs.read_bytes path` | 读原始字节，返回 `Bytes`。读图片/PDF/压缩包用这个 |
| `fs.write_bytes path bytes` | 写原始字节 |
| `fs.remove_if_exists path` | 删除，不存在返回 false（不报错）。清理脚本用这个 |

`fs.read_file` 仍然只接受 UTF-8 文本；遇到二进制会提示改用 `fs.read_bytes`。

**数学与时间**：`math.to_int` / `math.to_float` / `math.pow` / `math.round` / `time.format_ms ms fmt`（`%Y-%m-%d %H:%M:%S` 风格）。

### 18.4 爬虫修复记录与验收边界

对抗测试中的 4 项 crawl P1 已按协议修复并在 Windows/Kali workspace 实测：RFC 3986 query 继承只发生于空路径引用；307/308 保留 method/body/end-to-end headers，301/302/303 按规则转 GET；`max_body` 限解压后 bytes 并限制压缩 wire 输入；robots 连续 User-Agent 合组且按 product token/具体组选择。HTTP 本地 wire、解压炸弹、cookie、robots、编码和 redirect 测试双端通过；Linux workspace HTTPS suite 1 项显式 opt-in ignored，未经外网授权未运行 live HTTPS。

按原始《核验汇总-Mynux-0.6-全量复现》记录的 P2/P3，crawler 条目最终处置如下：

- P2-10 已修并双端验证：HTML parser 对 `<script>`/`<style>` 按 raw-text 处理，JS/CSS 里的伪标签不会生成节点/链接；visible text 选择排除脚本样式正文。Windows/Kali `crawl_html` 各 9/9，crawler crate 全部本地测试通过。
- P2-11 已修：重复响应头按到达顺序聚合为 List（同名字段只有一个时仍为 Text），逐一保留多条 `Set-Cookie` 等字段；crawler 回归覆盖。
- P2-12 已修：支持 concatenated gzip members、重复/stacked Content-Encoding 反序解码、每层 `max_body` 限流与短 zlib framing 拒绝；未知编码显式保留/拒绝，不再误报。
- P3-01 已修：共享选择器支持 `*`；空属性名报 `Parse: empty attribute name`，不再用空结果代替语法校验。
- P3-02 保留契约：并发 `crawl()` 按任务完成顺序聚合；需要输入种子顺序的调用方应按 URL/种子索引重排。

以上条目均已闭环；HTTPS live smoke 仍为显式 opt-in ignored，不计入固定集。

### 18.5 后端一致性

0.5 里同一份程序在 `run`/`vm`/`native` 下可能得到不同结果。0.6 的目标是**三端一致**，最终验收（backend parity 28/28、native 37/37、AOT CLI 双端 9/9）确认下列契约生效；不支持的后端子集仍按明确边界拒绝或回退：

- `vm` 的零参 `collections.list` / `collections.map` 返回空容器，不再返回函数对象。
- `native` 不再"口头说已回退但实际退出"；不再吞掉顶层语句。
- 报错前已产生的 stdout 在三端都**保留**（不会因为后端不同而时有时无）。
- `--max-steps` 的报错显示你设置的预算值（原来 `native` 永远显示 10000000）。
- **步数单位差异**：`run`/`native` 按语句与循环迭代计数，`vm` 按字节码指令计数（一轮循环约等于 8 个 vm 步）。三者预算含义不同，设置时请注意；`mynux help run|vm|native` 会写明各自默认值与单位。
- AOT 超出代码窗口时返回 rc=2 诊断而不是 Rust panic（rc=101），且构建失败会删除旧产物，不会让 CI 误发旧二进制。

### 18.6 诊断

- **没有幽灵首错**：真实语法错误不再被一条指向 `function main {` 的假错误埋掉。
- **错误码**：`check` 的诊断为每条带稳定错误码（如 `E1201`），可用 `mynux explain E1201` 查看含义与修复建议。
- LSP 的 hover 返回**真实可运行的**签名（`function foo a:Int b:Int returns:Int`），不再是无法解析的圆括号逗号写法。

### 18.7 性能

详见《总体大纲》第 7 节与《详录》第 10.6 节。要点：
- 0.6 初版：默认 `run` 在循环密集型程序上比 0.5 快 11%～35%，`native` 快约 22%（循环体环境复用、变量表换 FxHash）。
- 最终收尾轮函数调用：`StackFrame` 改用 `Rc<str>` 并在函数/类定义时预计算帧元数据，成功调用路径不再为帧名/文件分配字符串；同机 `func-call-treewalk` 中位由 6.8871 ms 降到 **5.5282 ms（−19.7%）**，`alloc-object-treewalk` −17.4%，`treewalk-fib-loop` −9.4%。
- `gc::should_collect` 早退、语句 span 复用、内联 observer/step 路径等降低每语句固定成本；全部不改变语言语义。Windows 与 Linux 的绝对耗时仍受宿主进程/文件系统开销影响，不承诺两端数值完全相等。

### 18.8 从 0.5 迁移的检查清单

1. 对目标程序运行 `mynux check` 并记录真实结果。`check` 做静态契约检查：错误级诊断使退出码为 2，`run` 也会以非零拒绝或报同语义错误；E1202/E1204 等只是警告，不改变退出码。
2. 搜索代码里命令参数位置的裸 `true` / `false` / `null`，确认你确实想要布尔值。
3. 搜索 `$变量[下标]`，确认它现在真的在取下标。
4. 搜索 `(` 内出现 `>` 的地方，改成 `((...))` 或把重定向移出去。
5. 搜索 `exit`，确认参数是 Int。
6. 如果脚本依赖"无入口静默成功"，补一个显式 `function main {}`。
7. 如果用了 `read`，按 18.1 第 10 条重写按行循环。

另外检查两处 0.6 收尾行为：表达式双引号字符串现在会插值（见 18.1 第 18 条），以及未声明 `$name` 的 E1204 只是警告（不要依赖 check 退出码拦截拼写错误）。

## 0.6.0 定版说明（2026-12-28，最终）

标准库调用可以直接传入当前作用域中的裸变量名，例如 `collections.len items`。外部命令仍保留命令行文字参数规则。响应 `headers` 中只有一个同名字段时值是 Text，同名字段重复时值是按到达顺序排列的 List，适用于 `Set-Cookie` 等字段。Windows 命令路径可以使用 `sub\tool.exe` 或引号包裹的路径，花括号插值支持 `${items[0]}` 与链式 `${m[0][1]}`，表达式双引号字符串也共享这套插值；函数调用支持 `f(1, 2)`。模块/导入名段支持连字符包名（`import demo-core.core`，vendor 子模块声明短名即接受）；泛型调用的类型实参个数不符时 run/vm 与 check 一致拒绝（rc=2）；模块内函数与构造器报错时错误位置与栈帧归因到定义文件。

0.6.0 已定版：源码优化、双端全量验收（Windows workspace 763/0 + 固定集 211/0/0；Kali workspace 全量 + 固定集 211/0/0）、发布包（Windows ZIP/Setup.exe，Linux tar.gz/Setup.run/.deb）与隔离安装/卸载闭环均已完成。最终源码提交由 tag `0.6.0` 指向，发布物与 SHA256 清单在 `D:\engineering\releases\0.6.0-final` 和 `D:\engineering\0.6`；最终收尾修复与性能证据见《详录》B.6 与 10.6 节。