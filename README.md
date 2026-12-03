# tblr

Tus bases MySQL y PostgreSQL en la terminal, directo o por SSH: explorar esquemas y tablas, ver y editar filas, y escribir SQL con sugerencias. La base hace respetar tus permisos, y tblr los muestra antes de que intentes algo.

Hecho con las decisiones de [`../tui-ux`](../tui-ux): se ve como gowa, rymus y gocal, se maneja con el teclado y también funciona con el ratón.

## Qué hace

- **Conexiones** guardadas con nombre, motor, servidor, usuario y base, con un color opcional (en rojo, producción se reconoce en toda la pantalla). Si pegas una dirección `postgres://…` o `mysql://…`, se rellena el formulario entero.
- **Por SSH**, con el `ssh` de tu sistema: funcionan tus alias de `~/.ssh/config`, `ProxyJump`, `IdentityFile`, el agente y `known_hosts`. Un servidor nuevo muestra su huella antes de conectar. Si el servidor pide contraseña, también se puede guardar.
- **Permisos**: al conectar, tblr dice si tu usuario puede cambiar datos, y en el árbol marca las tablas que solo puede leer. **Solo lectura** por conexión: la base misma rechaza cualquier cambio (`SET SESSION … READ ONLY`).
- **Explorar**: esquemas y tablas, cada una con **Datos**, **Estructura** (tipos, nulos, valores por defecto, llaves), **Índices** y llaves foráneas, y su **DDL**. Las filas se cargan de a 300 al llegar al final; NULL se distingue del texto vacío.
- **Filtrar** (`f`, un WHERE), **ordenar** por una columna (`o` o un clic en su encabezado) y **contar** las filas.
- **Editar celdas** (`e`) en tablas con llave primaria. Los cambios quedan marcados hasta guardarlos (`w`), y se guardan juntos en una transacción. Antes de guardar se muestran los UPDATE. Sin permiso, se pueden copiar en vez de ejecutar.
- **Editor de SQL**:
  - `ctrl e` ejecuta la sentencia bajo el cursor y `F6` ejecuta todo el script.
  - `ctrl c` cancela lo que está corriendo.
  - Sugiere tablas, columnas (también por alias) y palabras de SQL mientras escribes.
  - Colorea el SQL, lo formatea (`ctrl l`) y lo explica con EXPLAIN (`ctrl x`).
  - Marca en el editor dónde está el error.
- **Protecciones**: un UPDATE o DELETE sin WHERE, DROP o TRUNCATE preguntan antes, con Cancelar elegido. Para un DROP DATABASE o DROP SCHEMA hay que escribir el nombre. Si dejas una transacción abierta (con BEGIN), se ve arriba, y salir pregunta antes.
- **Historial** de lo que ejecutaste por conexión, y **consultas guardadas** con nombre (`h`).
- **Exportar** (`x`) a CSV, JSON, INSERT o Markdown, al portapapeles o a un archivo. Nunca sobrescribe un archivo, y en el CSV lo que se ejecutaría como fórmula queda como texto.
- **Borradores**: lo que escribes en cada consulta se guarda solo y vuelve al reconectar.
- `ctrl r` reinicia en el sitio, con la misma conexión, las mismas pestañas y la misma pestaña elegida.

## Instalar

```sh
cd ~/code/allison/tuis/tblr
cargo build --release && cp target/release/tblr ~/.local/bin/tblr.new && mv -f ~/.local/bin/tblr.new ~/.local/bin/tblr
```

## Usarla

```sh
tblr                 # tus conexiones
tblr Producción      # directo a una conexión, por su nombre
tblr demo            # una tienda inventada, para verla sin una base
```

La primera vez, `n` crea una conexión. También puedes pegar una dirección con `⌘V`. En el formulario, cada campo explica para qué sirve. **Probar** se conecta sin guardar nada y dice qué puede hacer tu usuario.

Con SSH, el **Host** de la base es el que ve el servidor SSH: casi siempre `localhost`, o el nombre interno de la base. En **Servidor SSH** sirve un `Host` de tu `~/.ssh/config`. La llave y el usuario pueden quedar vacíos si ya están ahí o en tu agente.

## Teclas

| Tecla | Qué hace |
|---|---|
| `↑ ↓` `j k` · `⏎` | moverse · abrir |
| `/` | buscar tablas (sin importar tildes ni mayúsculas) |
| `n` · `ctrl w` · `[` `]` · `1`–`9` | nueva consulta · cerrar la pestaña · pestaña anterior, siguiente · ir a una |
| `tab` | el panel siguiente (árbol, editor, resultados) |
| `ctrl e` · `F6` · `ctrl c` | ejecutar la sentencia · todo el script · cancelar |
| `tab` en el editor | sugerir (y completar) |
| `ctrl l` · `ctrl x` | formatear · EXPLAIN |
| `v` | Datos, Estructura, Índices, DDL |
| `⏎` · `y` · `Y` | ver la celda entera · copiar la celda · copiar la fila |
| `e` · `w` · `u` | editar la celda · guardar los cambios · deshacer un cambio |
| `f` · `F` · `o` | filtrar · quitar el filtro · ordenar por la columna |
| `x` · `m` | exportar · menú de la celda (o clic derecho) |
| `h` | historial y consultas guardadas |
| `b` | otra base del servidor (PostgreSQL) |
| `c` | volver a las conexiones |
| `:` `ctrl k` | cualquier acción por su nombre |
| `p` | opciones: tema del sistema, oscuro, claro, sin colores |
| `<` `>` | árbol más angosto, más ancho (o arrastra su borde) |
| `?` · `ctrl r` · `q` | todas las teclas · reiniciar en el sitio · salir |

**Ratón:** un clic elige, un doble clic abre, el clic derecho abre el menú de lo que está debajo y la rueda desplaza lo que está bajo el puntero.

## Tus datos

Todo está en `~/.tblr` (o en `TBLR_HOME`):

- `conexiones.toml`: las conexiones. Se puede editar a mano; tblr lo vuelve a leer cuando la ventana vuelve al frente.
- Las contraseñas de la base y de SSH están en el **Llavero de macOS** (servicio `tblr`), nunca en un archivo.
- `ajustes.toml`: el tema, el ancho del árbol y la última conexión.
- `historial/`, `guardadas.toml` y `borradores/`: lo que ejecutaste, lo que guardaste con nombre y lo que estabas escribiendo, por conexión.
- `errors.log`: lo que falló, una línea por error.

Borrar una conexión (`d`) también borra sus contraseñas del Llavero. La base no se toca.

## El código

Rust con ratatui.

- **PostgreSQL**: tokio-postgres con el protocolo simple, así cada valor llega como texto, igual que en psql.
- **MySQL**: mysql_async.
- **Demo**: SQLite en memoria.
- **Túnel**: el `ssh` del sistema (`src/ssh.rs`), con tblr como su `SSH_ASKPASS` cuando hay una contraseña guardada.
- **Conexiones por sesión**: dos, una para lo que ejecutas y otra para explorar, así una consulta larga no congela el árbol.

```sh
cargo test                                   # todo, contra la demo
TBLR_SNAPSHOT=1 cargo test snapshot -- --nocapture   # la interfaz como texto
```

Las pruebas contra servidores reales necesitan PostgreSQL, MySQL y un servidor SSH en Docker:

```sh
docker network create tblr-net
docker run -d --name tblr-pg --network tblr-net -e POSTGRES_PASSWORD=secreto -e POSTGRES_DB=tienda -p 55432:5432 postgres:16-alpine
docker run -d --name tblr-my --network tblr-net -e MYSQL_ROOT_PASSWORD=secreto -e MYSQL_DATABASE=tienda -p 53306:3306 mysql:8.0
ssh-keygen -t ed25519 -N "" -f /tmp/tblr-key
docker run -d --name tblr-ssh --network tblr-net -p 52222:2222 -e USER_NAME=tblr -e PUBLIC_KEY="$(cat /tmp/tblr-key.pub)" \
  linuxserver/openssh-server   # con AllowTcpForwarding yes y PerSourcePenalties no en /config/sshd/sshd_config
TBLR_LIVE=1 TBLR_SSH_KEY=/tmp/tblr-key cargo test live -- --nocapture
```
