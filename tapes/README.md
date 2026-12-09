# Grabaciones

Los GIF del README salen de estos guiones, con [VHS](https://github.com/charmbracelet/vhs). Hay un guion por GIF.

```sh
brew install vhs ttyd      # y ffmpeg
cargo build --release
vhs tapes/tablas.tape      # escribe docs/tablas.gif
for t in tapes/*.tape; do [ "$t" = tapes/style.tape ] || vhs "$t"; done   # todos
```

| Guion | Escribe | Muestra |
|---|---|---|
| `tablas.tape` | `docs/tablas.gif` | abrir una tabla y recorrer sus vistas |
| `consulta.tape` | `docs/consulta.gif` | el editor de SQL |
| `diagrama.tape` | `docs/diagrama.gif` | el diagrama del esquema |
| `filtrar.tape` | `docs/filtrar.gif` | filtrar y ordenar |
| `ayuda.tape` | `docs/ayuda.gif` | la ayuda `?` |

- `style.tape` es el aspecto (tamaño, tema, letra).
- `demo.sh` arranca `tblr demo` (una base SQLite de mentira), con `TBLR_HOME` y `HOME` temporales y el entorno vacío:
  una grabación nunca muestra nada propio.
- En Enter abre la tabla y mueve el foco a ella: no hace falta `Tab`, que volvería al árbol.
