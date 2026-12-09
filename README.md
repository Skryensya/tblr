# tblr

Tus bases MySQL y PostgreSQL en la terminal, directo o por SSH: explorar esquemas y tablas, ver y editar filas, y escribir SQL con sugerencias. La base hace respetar tus permisos, y tblr los muestra antes de que intentes algo.

Hecho con las decisiones de [`../tui-ux`](../tui-ux): se ve como gowa, rymus y gocal, se maneja con el teclado y también funciona con el ratón.

## Qué hace en pantalla

Cada función tiene su propia grabación. Todas usan la base de ejemplo (`tblr demo`, SQLite): ninguna toca una base tuya.

### Tablas, estructura y DDL

`⏎` abre una tabla. `v` cambia entre **Datos**, **Estructura** (tipos, nulos, valores por defecto, llaves), **Índices** y
llaves foráneas, y su **DDL**.

![Abrir una tabla y recorrer sus vistas hasta el DDL](docs/tablas.gif)

### Escribir SQL

`n` abre una consulta nueva. `ctrl e` ejecuta la sentencia bajo el cursor y `F6` todo el script. Sugiere tablas,
columnas y palabras de SQL mientras escribes; `ctrl l` formatea y `ctrl x` explica con EXPLAIN.

![Una consulta ejecutada con ctrl e](docs/consulta.gif)

### El diagrama de un esquema

`d` dibuja las tablas del esquema como cajas y sus llaves foráneas como líneas. Al elegir una tabla se resaltan sus
relaciones; `v` cambia el detalle y `⏎` abre la tabla.

![El diagrama del esquema de ejemplo](docs/diagrama.gif)

### Filtrar y ordenar

`f` escribe un WHERE, `o` ordena por la columna donde estás (o un clic en su encabezado). Arriba se ve qué filtro y qué
orden están puestos.

![Filtrar pedidos con id > 1 y ordenar por id](docs/filtrar.gif)

### Ayuda

`?` muestra todas las teclas, y `:` busca cualquier acción por su nombre.

![Todas las teclas](docs/ayuda.gif)

## Qué hace

- **Varias conexiones abiertas a la vez**: cada una con su árbol, sus pestañas y su posición. `c` cambia entre ellas o abre otra (las abiertas van primero); arriba se ven todas en su color, la que está en pantalla rellena. `{` `}` pasan a la anterior o la siguiente. `ctrl o` reconecta la que está en pantalla sin perder sus pestañas (útil si el servidor la cortó), y `ctrl d` la cierra.
- **Conexiones** guardadas con nombre, motor, servidor, usuario y base, con un color opcional (en rojo, producción se reconoce en toda la pantalla). Si pegas una dirección `postgres://…` o `mysql://…`, se rellena el formulario entero.
- **Por SSH**, con el `ssh` de tu sistema: funcionan tus alias de `~/.ssh/config`, `ProxyJump`, `IdentityFile`, el agente y `known_hosts`. Un servidor nuevo muestra su huella antes de conectar. Si el servidor pide contraseña, también se puede guardar.
- **Permisos**: al conectar, tblr dice si tu usuario puede cambiar datos, y en el árbol marca las tablas que solo puede leer. **Solo lectura** por conexión: la base rechaza los cambios (`SET SESSION … READ ONLY`) y tblr no ejecuta lo que la volvería de escritura. Protege de errores; para una garantía total, conéctate con un usuario que solo tenga permiso de lectura.
- **Explorar**: esquemas y tablas, cada una con **Datos**, **Estructura** (tipos, nulos, valores por defecto, llaves), **Índices** y llaves foráneas, y su **DDL**. Las filas se cargan de a 300 al llegar al final; NULL se distingue del texto vacío.
- **Diagrama** (`d`): un lienzo con las tablas de un esquema como cajas y sus llaves foráneas como líneas.
  - Lo que no apunta a nadie queda a la izquierda, y cada tabla a la derecha de las que referencia. Cada línea sale de la columna que tiene la llave (`N`: muchas filas) y llega a la llave que referencia (`◀`), esquivando las demás cajas.
  - **Es un lienzo**: arrastra el fondo para mover la vista, o arrastra una caja para ponerla donde quieras (sus líneas se vuelven a trazar al soltarla, y la caja se queda ahí aunque cambies el detalle). `a` las ordena otra vez. La rueda, `HJKL` y `PgUp`/`PgDn` también mueven la vista.
  - Las relaciones se leen: al elegir una tabla (flechas o un clic), sus líneas se resaltan con las columnas que unen (`cliente_id → id`) y abajo se lee a qué apunta (`→`) y quién la referencia (`←`). `e` pone las columnas en todas las líneas.
  - `⏎` (o doble clic) abre la tabla y `s` su estructura. `v` cambia el detalle: columnas con su tipo, solo las llaves, o solo los nombres. Las tablas muy anchas muestran sus llaves primero y dicen cuántas columnas esconden.
  - Las tablas sin relaciones quedan abajo y las vistas se marcan. Una tabla que se apunta a sí misma o un ciclo también tienen su línea. Vale en PostgreSQL, MySQL y la demo; las llaves de varias columnas son una sola línea.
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
- **Exportar** (`x`) a CSV, JSON, INSERT o Markdown, al portapapeles. En el CSV, lo que se ejecutaría como fórmula queda como texto.
- **Dumps en segundo plano**: guardar en un archivo todas las filas de una tabla (con su filtro y su orden), el resultado de una consulta o toda la base. Mientras corren puedes seguir trabajando, o cambiar y cerrar conexiones; arriba se ve cómo van (`⠋ dump 45 %`) y cómo terminaron (`✓ dump listo`, `✗ un dump falló`), y `D` los lista: barra, filas, MB, cuánto falta y en qué tabla va, o por qué falló.
  Los dumps se guardan **comprimidos en zip por defecto** (`clientes.csv.zip`, con `clientes.csv` adentro, en streaming: la memoria no crece): si le quitas el `.zip` al nombre queda el archivo tal cual. Para **cargar** uno, la paleta (`:`) tiene «Abrir un script o dump (.sql o .zip)»: lo lee (de un `.zip` toma el único `.sql` que tenga) y lo deja en una consulta nueva, que `F6` ejecuta con la confirmación de siempre si algo borra o cambia todo. Tope de 64 MB; para dumps más grandes, `psql` o `mysql`.
  - **Una tabla**: trae todas sus filas aunque en pantalla haya 300, en tandas de 1000; la memoria no crece con el tamaño.
  - **Una consulta**: si su resultado está entero, guarda eso. Si se cortó en 10.000 filas y solo lee, la vuelve a ejecutar aparte para traerlas todas. Si cambia datos, no la repite y guarda solo lo que llegó.
  - **Toda la base** (`x` sobre un esquema, o `m`): un SQL que la reconstruye en una base vacía, con `psql` o `mysql`. Incluye:
    - las tablas, con sus filas en INSERT de 100;
    - las vistas, cada una después de las que lee, y en PostgreSQL las materializadas;
    - los índices y las llaves;
    - en PostgreSQL, además, las secuencias en el valor en que iban, los tipos propios (enums, dominios, compuestos) y las extensiones.

    No incluye funciones, triggers ni permisos.
  - **Coherencia**: todo sale de una sola foto de la base, aunque mientras tanto alguien escriba.
  - **El archivo**: se escribe como `nombre.part` y recibe su nombre solo cuando está completo. Si falla o lo detienes (`x` en la lista), no queda nada a medias. Nunca sobrescribe un archivo, y si la carpeta no se puede escribir, el campo lo dice antes de empezar.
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
| `d` | diagrama del esquema (en él: arrastrar mueve la vista o una caja, `v` el detalle, `e` etiquetas, `a` ordenar, `⏎` abre la tabla) |
| `⏎` · `y` · `Y` | ver la celda entera · copiar la celda · copiar la fila |
| `e` · `w` · `u` | editar la celda · guardar los cambios · deshacer un cambio |
| `f` · `F` · `o` | filtrar · quitar el filtro · ordenar por la columna |
| `x` · `m` | exportar o guardar las filas (sobre un esquema: dump de toda la base) · menú de la celda (o clic derecho) |
| `D` | los dumps: cómo van, cómo terminaron; `x` detiene, `r` repite, `⏎` muestra el archivo en Finder |
| `h` | historial y consultas guardadas |
| `b` | otra base del servidor (PostgreSQL) |
| `c` · `{` `}` | cambiar de conexión o abrir otra · la anterior, la siguiente |
| `ctrl o` · `ctrl d` | reconectar esta conexión (mismas pestañas) · cerrarla |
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

## Seguridad

- **Contraseñas** de la base y de SSH en el Llavero, nunca en un archivo ni en el historial: lo que menciona PASSWORD o IDENTIFIED no se guarda en él. Un ítem del Llavero creado con la herramienta `security` lo puede leer cualquier programa que corra con tu usuario; es el mismo nivel que tu `~/.ssh`.
- **SSH** con tu `ssh`: un servidor nuevo muestra su huella antes de confiar, y uno cuya huella cambió no se acepta.
- **TLS** en «auto» cifra cuando el servidor puede, pero no revisa quién es (como `sslmode=prefer` de libpq). Para una base en internet sin SSH, usa «requerido».
- **Lo que viene de la base** (nombres, valores, mensajes) nunca llega a la terminal como comando: los caracteres de control se quitan antes de dibujar y de escribir el log.
- **Valores en el SQL que arma tblr** (guardar celdas, filtrar por un valor, INSERT exportados): con una barra invertida van como `E'…'` en PostgreSQL y en hexadecimal en MySQL, así significan lo mismo con cualquier configuración del servidor.

## El código

Rust, con diseño guiado por el dominio (DDD) en cuatro crates. Las dependencias apuntan hacia adentro, y Cargo lo hace cumplir: una crate no puede usar lo que no declara, y una prueba revisa que nadie lo declare.

| Crate | Qué tiene | Depende de |
|---|---|---|
| `crates/domain` | El modelo, sin E/S: conexiones, catálogo, el diagrama de un esquema (qué caja va dónde y por dónde pasa cada línea), resultados, el análisis de SQL (sentencias, peligro, sugerencias, formato), los cambios a celdas y sus UPDATE, la exportación y cómo escribe nombres y valores cada motor | nada de tblr |
| `crates/application` | Los casos de uso y sus puertos (traits): administrar conexiones, y un espacio de trabajo por conexión abierta (catálogo, pestañas, SQL, cambios, historial, borradores) | domain |
| `crates/infrastructure` | Los adaptadores que implementan los puertos: PostgreSQL (tokio-postgres, protocolo simple), MySQL (mysql_async), la demo en SQLite, el túnel con el `ssh` del sistema, el Llavero, los archivos de `~/.tblr` y el portapapeles | domain, application |
| `crates/tui` | La terminal (ratatui): el estado de pantalla de cada conexión abierta, teclas, ratón y dibujo; `compose.rs` es la raíz que conecta los adaptadores con los casos de uso | todas |

Cada conexión abierta tiene dos conexiones a la base: una para lo que ejecutas y otra para explorar, así una consulta larga no congela el árbol.

```sh
cargo test --workspace                       # todo, contra la demo y con dobles en memoria
TBLR_SNAPSHOT=1 cargo test snapshot -- --nocapture   # la interfaz como texto
```

Las pruebas contra servidores reales necesitan PostgreSQL, MySQL y un servidor SSH en Docker:

```sh
docker network create tblr-net
docker run -d --name tblr-pg --network tblr-net -e POSTGRES_PASSWORD=secreto -e POSTGRES_DB=tienda -p 55432:5432 postgres:16-alpine
docker run -d --name tblr-my --network tblr-net -e MYSQL_ROOT_PASSWORD=secreto -e MYSQL_DATABASE=tienda -p 53306:3306 mysql:8.0
ssh-keygen -t ed25519 -N "" -f ~/.tblr/dev/key   # fuera de /tmp, que el sistema limpia
docker run -d --name tblr-ssh --network tblr-net -p 52222:2222 -e USER_NAME=tblr -e PUBLIC_KEY="$(cat ~/.tblr/dev/key.pub)" \
  linuxserver/openssh-server   # con AllowTcpForwarding yes y PerSourcePenalties no en /config/sshd/sshd_config
TBLR_LIVE=1 TBLR_SSH_KEY=~/.tblr/dev/key cargo test --workspace live -- --nocapture
```

La prueba del dump completo (`live_database_dump_restores`) usa la base `empresa` de `dev/` (cómo cargarla está al principio de cada archivo). Hace el dump, lo restaura en una base nueva y compara tabla por tabla las filas, las vistas, las llaves y los índices.
