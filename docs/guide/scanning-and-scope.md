# Scanning and scope

[← Guide index](README.md)

`imgdedup` takes one or more paths to scan and decides which files are *candidate*
images before it ever looks at content. This page covers the flags that control
that scope.

```text
imgdedup [OPTIONS] <PATH>...
```

`<PATH>...` is one or more files or directories. Directories are scanned
recursively by default.

## Overlapping or repeated paths

Passing the same path twice, or one path nested inside another
(`imgdedup ./photos ./photos/2024`), is scanned as if you had only passed the
outer path once — nothing is walked twice, and nothing is reported as
duplicate or hard-linked to itself just because you named it more than once.

Two scope rules limit how much collapsing is safe:

- With `--no-recurse`, a path's scan only reaches its own direct-child
  *files* — a nested path that is itself a file directly inside another path
  you passed is still collapsed, but a nested *directory* (or anything
  deeper inside one) is scanned independently, since the outer path's scan
  never reaches it.
- A hidden path you name explicitly is always included (see below), even
  when it sits inside another path you also passed, so — without `--hidden`
  — it is never collapsed into that outer path. (With `--hidden`, the outer
  path's own scan already reaches it, so it collapses like any other nested
  path; the result is the same either way.)

## Recursion: `--no-recurse`

By default `imgdedup` descends into subdirectories. Pass `--no-recurse` to scan
only the top level of each path:

```sh
imgdedup --no-recurse ./inbox
```

## Hidden files: `--hidden`

Files and directories whose names start with `.` are skipped by default. Include
them with `--hidden`:

```sh
imgdedup --hidden ./photos
```

A hidden path that you pass *explicitly* as a scan root is always included — the
hidden filter only applies to entries discovered during the walk.

## Symbolic links: `--follow-symlinks`

Symbolic links are not followed by default. Pass `--follow-symlinks` to traverse
them:

```sh
imgdedup --follow-symlinks ./library
```

If a symlink (or a symlinked directory) gives a file a second route to
somewhere already reachable directly — for example, a symlinked directory
pointing at content also present under its real path — that file is counted
**once**, reported at its real, non-symlink location. It is never reported as
a hard-linked set: a true hard link is two independent names for one file,
while this is one file reached two ways, and the difference matters for what
removing it would actually do. A genuine duplicate elsewhere in the tree is
still found and still reported as reclaimable — the alias never hides it.

This holds no matter how many paths you pass. If a symlink under one scanned
path points into another (`imgdedup --follow-symlinks A B`, where something in
`A` links into `B`), the file is still counted once, at its real location under
`B` — and the result does not depend on the order you list the paths in.

Only follow links in a tree you control. Followed links take the scan — and
with `--apply`, removals — wherever they point, including outside the paths you
named. On a folder other people can write to, someone can plant a link to a
directory of yours so that your own files show up as removable duplicates.
Without `--follow-symlinks`, links are not followed during the scan, and a
directory replaced by a link after the scan is refused at apply time (see
[Re-validated at apply time](removing-duplicates-safely.md#re-validated-at-apply-time)),
apart from the brief gap described there.

## Extension allow-list: `--ext`

Only files whose extension is on the image allow-list are considered. The default
list is:

```text
jpg  jpeg  png  gif  webp  bmp  tif  tiff
```

Matching is case-insensitive. Replace the list entirely with `--ext`, giving a
comma- or space-separated set (leading dots are tolerated):

```sh
imgdedup --ext "png,webp" ./screenshots
```

> The extension is only a first filter. After it, every candidate's **content** is
> confirmed to be a real image by its magic bytes, so a text file renamed
> `photo.jpg` is rejected and never acted on. A file whose content cannot be
> confirmed as a supported image is skipped (the safe direction).

## Next

- [Choosing what to keep](choosing-what-to-keep.md)
- [Removing duplicates safely](removing-duplicates-safely.md)
