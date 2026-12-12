# Kitchen sink

Every Markdown construct Tide knows about, in one file.

## Headings

# H1
## H2
### H3
#### H4
##### H5
###### H6

## Inline styles

*emphasis*, **strong**, ***both***, ~~strikethrough~~, `inline code`,
[link](https://example.com), <u>underline</u>, <kbd>Ctrl</kbd>+<kbd>Q</kbd>,
<b>bold html</b>, <i>italic html</i>, <s>struck html</s>, <code>code html</code>,
line one<br>line two.

An autolink: <https://example.com>.

## Code

Inline `let x = 1;` and a fenced block:

```rust
fn main() {
    let greeting = "hello";
    println!("{greeting}, tide");
}
```

```sh
#!/bin/sh
for file in *.md; do
    echo "== $file"
done
```

    indented code block
    keeps its spacing

## Quotes and alerts

> A plain blockquote.
>
> > Nested one level deeper.

> [!NOTE]
> Useful information.

> [!TIP]
> A helpful hint.

> [!IMPORTANT]
> Something important.

> [!WARNING]
> Watch out.

> [!CAUTION]
> Dangerous.

## Lists

- bullet one
- bullet two
  - nested bullet
    - deeper still
  - nested again
- bullet three

1. ordered one
2. ordered two
   1. nested ordered
   2. nested ordered two
3. ordered three

- [x] checked task
- [ ] unchecked task
- plain item with a [link](https://example.com)

## Table

| Left | Centre | Right | Default |
|:-----|:------:|------:|---------|
| a    | b      | c     | d       |
| longer cell | 2 | 3 | wrapped text that should wrap inside its cell when the table gets narrow |
| 你好 | emoji 👨‍👩‍👧 | flag 🇺🇸 | e\u0301 |

A narrow table:

|a|b|
|-|-|
|1|2|

## Rules

---

## Images

Block image:

![gradient](assets/gradient.png)

Inline image in prose: before ![tiny](assets/gradient.png) after.

## Details

<details>
<summary>Click to expand</summary>

Hidden body with **Markdown** inside.

- a list
- inside details

```sh
echo "nested code"
```

</details>

<details>
<summary>Outer</summary>

<details>
<summary>Inner</summary>

Nested body.

</details>

</details>

## HTML block

<hr>

A raw HTML block above this line stays inert.

## Long paragraph

Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod tempor
incididunt ut labore et dolore magna aliqua. Ut enim ad minim veniam, quis
nostrud exercitation ullamco laboris nisi ut aliquip ex ea commodo consequat.
Duis aute irure dolor in reprehenderit in voluptate velit esse cillum dolore eu
fugiat nulla pariatur. Excepteur sint occaecat cupidatat non proident, sunt in
culpa qui officia deserunt mollit anim id est laborum.
