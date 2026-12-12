# {{name}}

An HTTP app on [h3](https://h3.dev), running on
[ES Runtime](https://esrun.opentechf.org). Routes and validation live in
`src/app.ts`, the server in `src/server.ts`, the greeting in
`src/hello.ts`.

```sh
{{pm}} install
{{pm}} run dev     # http://localhost:3000
{{pm}} run test    # routes tested through app.fetch, no server needed
{{pm}} run build   # dist/server.js
{{pm}} run start   # runs the build with only the permissions it needs
```
