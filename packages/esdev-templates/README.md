# @opentf/esdev-templates

The project templates [`esdev create`](https://esrun.opentechf.org/esdev/create)
writes. You do not install this package: esdev fetches it, checks it against
the registry's published sha512, and reads the newest release that supports
the esdev you run.

```sh
esdev create my-app                         # the newest templates this esdev reads
esdev create my-app --templates=0.1.0       # a pinned release
esdev create my-app --from=./esdev-templates  # a local copy, for writing templates
```

## Where the templates are

A templates package says where its templates are in its `package.json` —
`"esdev": { "templates": "templates" }` here, `"esdev/templates"` in
`@opentf/create-afw` — and `engines.esdev` is the range of esdev versions that
read its format. This package's `catalog.json` lists the other packages esdev
reads beside it (`"packages": [ … ]`); a template name two packages define is
refused.

## Layout

```text
templates/
  catalog.json                 groups some templates are chosen behind
  <name>/
    template.json              label, description, group, options
    …                          the files every project from it gets
    _option/<option>/<value>/  files a choice adds or replaces
```

`template.json` names each option, its question and choices, and either a
`default` or, for a choice that adds a dependency, an `unattended` answer with
no default. A choice may also `omit` paths and add `devDependencies` and
`scripts` to the project's `package.json`. `engines.esdev` in this package's
`package.json` is the range of esdev versions that read its format.

An option asked only for some earlier answers says so with `when`, and what it
is otherwise with `otherwise`:

```json
{ "name": "server", "kind": "confirm", "question": "Add API routes?",
  "default": "no", "when": { "render": ["static", "client"] }, "otherwise": "yes",
  "choices": [ … ] }
```

A choice that only works with some package managers names them, and is offered
only there: `"packageManagers": ["bun"]`. A package in `devDependencies` can
carry a range, `"typescript@<6.1.0"`, which pins the newest stable release
inside it, in the template's own `package.json` too.

An option every template asks goes in `catalog.json`'s `options`, with its files
in `templates/_option/`. A template's own option or file of the same name wins.

A file whose real name would affect this repository is stored under another and
renamed when written: `_gitignore`, `_biome.json`.

Overlays nest. A file that depends on two choices sits under both:

```text
_option/language/ts/_option/server/yes/app/todos/page.tsx
```

It is written only when both are chosen, and the most specific file wins a
path: base files, then overlays under one option, then two.
