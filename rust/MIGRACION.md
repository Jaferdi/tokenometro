# Migración de Tokenometro de Python a Rust

Documento de trabajo para la IA que hace la migración. Después la revisa otra IA (Claude) contra el código
Python y contra los resultados de las pruebas de comparación. Léelo entero antes de escribir código.

- **Rama:** `feature/rust`, creada desde `develop` en el commit `8de3463`. Ese commit ya incluye la PR #39 (precios
  locales) y la #40, que quitó la compatibilidad con versiones antiguas (nombres en español, `CLAUDE_TOKENS_*`,
  `backfill`, `install.sh`/`start.sh`…). Lo que quitó la #40 no se porta.
- **Dónde va el código Rust:** en `rust/` dentro de este repo, junto al Python. No toques los ficheros Python
  (`tracker.py`, `start.py`, `install.py`, `statusline.py`, `cli.py`, `demo.py`, `tests/`). Son la referencia.
- **Si el Python cambia en `develop` mientras dura la migración**, se trae a esta rama y se porta también.
  La versión Rust tiene que igualar al Python de esta rama, no a uno antiguo.

## 0. Objetivo y reglas

**Objetivo:** un único ejecutable `tokenometro` que haga todo lo que hoy hacen `tracker.py`, `statusline.py`,
`start.py`, `install.py` y `cli.py`, con **el mismo comportamiento observable**:

- la misma base de datos SQLite (mismo esquema y mismas filas a partir de los mismos ficheros);
- el mismo JSON en la API (`/api/data`, `/api/session`, `/api/clients`);
- el mismo CSV o JSON en `report`, el mismo Markdown o JSON en `digest`;
- la misma salida de la statusline y el mismo `plan.json`;
- los mismos cambios en `settings.json` (instalación, recomendaciones aplicadas y deshechas, copias de seguridad);
- el mismo panel: el HTML/JS se sirve **byte a byte igual** que hoy.

**Reglas:**

1. **Es una traducción, no un rediseño.** No cambies comportamiento, textos, umbrales ni el orden de nada. Si
   encuentras un bug en el Python, **no lo arregles en Rust**: apúntalo en la sección 11 ("Hallazgos") con fichero,
   línea y caso que lo demuestra. Se decide después, y se arregla en los dos lados a la vez.
2. **Nada de funcionalidad nueva** ni configurabilidad extra.
3. **Las mismas sentencias SQL, copiadas literalmente.** La mayor parte del cálculo (costes, sumas, agrupaciones) se
   hace dentro de SQLite. Si Rust ejecuta exactamente las mismas consultas, los números salen iguales hasta el último
   decimal. No reescribas una consulta como bucle en Rust ni al revés.
4. **La base de datos es compartida.** Una `usage.db` escrita por Python la tiene que leer y seguir rellenando Rust, y
   al revés. Así se puede pasar de una versión a otra (y volver atrás) sin perder datos. No cambies el esquema.
5. **Dependencias:** solo las de la sección 3. Cualquier otra se justifica y se pide permiso antes.
6. **Comentarios:** solo para explicar un porqué que no sea obvio. Los comentarios del Python que expliquen un
   porqué (hay muchos y son buenos) se traducen junto a su código.
7. **Cada fase termina con sus pruebas de comparación en verde** (sección 9) antes de empezar la siguiente.
8. **No hagas commit ni push** salvo que el usuario lo pida. Al terminar cada fase, marca sus casillas aquí y deja
   el resumen de la comparación en la sección 10.

## 1. Qué hay que migrar (inventario)

Líneas de `tracker.py` en `8de3463`; pueden moverse un poco, busca por nombre de función.

| Fichero | Líneas | Qué hace | Destino en Rust |
|---|---|---|---|
| `tracker.py` | 3.769 | Ingesta, SQLite, cálculo, recomendaciones, servidor HTTP, panel HTML | casi todo el crate |
| `statusline.py` | 99 | statusLine de Claude Code: guarda `plan.json` e imprime el % del plan | subcomando `statusline` |
| `start.py` | 264 | Hook SessionStart: arranca el servidor en segundo plano si no está, modo plugin, actualización de `prices.json` | subcomando `start` |
| `install.py` | 189 | Instala, actualiza y desinstala: copia ficheros y edita `settings.json` | subcomandos `install` / `uninstall` |
| `cli.py` | 64 | Comando `tokenometro` de pipx | `main.rs` (enrutado de subcomandos) |
| `demo.py` | 291 | Datos inventados para probar | **no se migra**: se usa como generador de datos de prueba (sección 9) |
| `prices.json`, `clients.example.json` | — | Datos | se leen igual; no cambian de formato. `prices.local.json` (del usuario) tampoco |
| `hooks/hooks.json`, `.claude-plugin/*` | — | Manifiestos del plugin | se tocan en la fase 8 |

### 1.1 `tracker.py`, bloque a bloque

| Bloque | Funciones (línea aprox.) | Notas para portar |
|---|---|---|
| Rutas y entorno | `_claude_dirs` 31, `_windows_dirs_from_wsl` 41, `CLAUDE_HOME` 53, `_env` 72, constantes 76-96 | `CLAUDE_CONFIG_DIR` con lista separada por comas; WSL solo si hay **exactamente un** usuario de Windows; variables `TOKENOMETRO_*` (solo ese prefijo). `BASE` es la carpeta del ejecutable/datos (ver 4.1) |
| Ficheros pequeños | `read_json` 62, `read_head` 67, `_small_json` 84 | `_small_json` nunca falla: si no existe, está a medias o no es un objeto, devuelve `{}` |
| Clientes y proyectos | `_load_groups` 108, `_match` 123, `client_of` 134, `short_path` 138, `session_groups` 143, `reclassify` 163 | Solo `clients.json` con `{"clients": {...}, "projects": {...}, "cut": "AAAA-MM-DD"}`. Un valor de texto cuenta como lista de un elemento y las claves que empiezan por `_` se ignoran. `_match` busca el fragmento tal cual **o** con `/` cambiada por `-`. En `session_groups`, los empates de `max()` se resuelven por el **primero en orden de inserción** |
| Fecha local | `local` 172 | ISO con `Z` → hora local del sistema. `None` si no se puede leer (el registro se salta) |
| Esquema | `_ensure_schema` 183, `connect` 230 | Copiar el SQL literal, también las migraciones (`ALTER TABLE` + `UPDATE files SET offset=0`). WAL. Se vuelve a comprobar si cambia `PRAGMA schema_version`. `timeout=30` → `busy_timeout` de 30 s |
| Ajustes vistos | `seen_since` 242 | Formato de hora `%Y-%m-%dT%H:%M:%S.000Z` en UTC |
| Secretos | `_SECRET` 255, `input_head` 266 | Expresiones con *lookbehind*: necesitan `fancy-regex` (ver 5.2). El orden importa: normalizar espacios, cortar a 4000, enmascarar y **después** cortar al límite (400 si es `Bash` con `git `, si no 160) |
| Ingesta | `_text_len` 287, `_FIRST_TYPE`/`_WANTED_*` 301, `shape_parts` 306, `_handle` 323, `_ingest_file` 398, `ingest` 440, `maybe_ingest` 486 | El corazón. Ver sección 5.1: orden de recorrido, prefiltro por bytes, líneas incompletas, offsets, cabecera de 256 bytes para detectar ficheros reescritos, commit cada 5000 líneas, errores de BD agrupados en stderr una sola vez |
| Metadatos de subagentes | `agent_meta` 498 | glob `*/<session>/subagents/agent-<id>.meta.json` |
| Precios | `PRICES_LOCAL` 58, `own_prices` 507, `load_prices` 529, `_valid_prices` 544, `_from_litellm` 554, `refresh_prices` 573, `_currency_cfg` 613 | `own_prices`: `prices.json` (del repo, se sustituye en cada actualización) con `prices.local.json` (del usuario) encima, campo a campo; de `prices.local.json` solo se aceptan nombres `[A-Za-z0-9._:/@-]{1,80}` y números ≥ 0, porque acaban en el SQL. `_currency_cfg` solo lee el bloque `_currency` y la variable `TOKENOMETRO_CURRENCY`. Los precios propios siempre ganan a LiteLLM. LiteLLM se descarga como mucho una vez al día y se valida (nombre `claude-[a-z0-9-]{1,60}`, números 0-10000) porque acaba dentro del SQL. `round(x, 6)` |
| Idioma y moneda | `set_lang` 631, `tr` 639, `set_currency` 643, `currency` 647, `fnum` 658, `money` 664 | En Python son `threading.local` por petición. En Rust, pásalos como contexto (`struct Ctx { lang, currency }`), no como globales. `fnum` usa coma decimal en español. Hay unas 280 llamadas a `tr(en, es)`: mantén el mismo patrón, `tr(ctx, "en", "es")`, con los textos copiados literalmente |
| SQL de coste | `cost_terms` 669, `cost_expr` 689 | **Genera SQL** con los precios incrustados. El texto tiene que salir idéntico: mismo orden (nombre más largo primero, orden estable), mismo formato de número que el `repr` de Python (`4` si era entero en el JSON, `15.0` si era float). Ver 5.3 |
| Consultas | `q` 694 (filas como dict), `unpriced` 700 | |
| Informe mensual | `_cell` 706, `report` 711 | CSV con `csv` de Python (comillas mínimas, `\r\n`), BOM `\ufeff` solo en la respuesta HTTP. Se escribe en bytes para que Windows no ponga `\r\r\n`. `round(…, 4)` |
| Ritmo | `pace` 765 | |
| Datos del panel | `data` 800-992 | Arma el JSON de `/api/data`. El **orden de las llamadas** importa porque algunas recomendaciones se añaden a la lista y luego se ordena por `(status, -impact)` con ordenación estable |
| Ramas y tareas | `task_of` 997, `_GIT_BRANCH` 1004, `_CD` 1015, `branches_from_commands` 1031, `branches` 1054 | Expresiones regulares grandes con *lookbehind* |
| Coste fijo | `claude_md_chars` 1101, `fixed_cost` 1116 | Lee `CLAUDE.md` siguiendo `@imports` hasta cierta profundidad |
| Recomendaciones | `mcp_rec` 1166, `main_chain` 1209, `cache_miss_rec` 1226, `tool_output_rec` 1312, `reread_rec` 1378, `price_of` 1447, `ttl_rec` 1455, `error_loops_rec` 1525, `claude_md_rec` 1583, `model_fit` 2004, `recommendations` 2416-2811, `dynamic_recs` 2812 | Cada tarjeta tiene un `id` estable (`ctx`, `gaps`, `opus-agents`, `subagent-model`, `reads`, `statusline`, `output`, `mcp`, `cache-miss`, `tool-output`, `reread`, `error-loops`, `claude-md`, `model-fit`, `ttl-*`, `dyn-*`). Hay que portarlas **todas**, con los mismos campos |
| Aplicar y deshacer | `APPLY` 1617, `_dig` 1626, `change_settings` 1640, `apply_rec` 1662, `undo_rec` 1685, `attach_applied` 1707 | Escriben `settings.json` con copia `.bak-tokenometro-AAAAMMDDhhmmss`, escritura aparte y `rename`. JSON con `indent=2`, sin escapar no-ASCII, **conservando el orden de las claves** del usuario, y `\n` final |
| Benchmark | `_benchmark` 1727, `benchmark_text` 1743, `_bench_rows` 1763, `attach_benchmark` 1779 | |
| Autopiloto | `_pref` 1799, `auto_apply_on` 1804, `set_auto_apply` 1817, `auto_apply` 1832 | Acaba de cambiar en la PR #38 (`9d2aa4f`): porta la versión actual |
| Detalle de sesión | `session_detail` 1905 | `/api/session?id=` |
| Configuración del usuario | `read_config` 1941 | Lee `settings.json`, plugins en `plugins/cache/<mkt>/<name>/*` ordenados por mtime, `skills/caveman`, `agents/*-sonnet.md`, `CLAUDE.md` |
| Plan | `SUBMETER_GLOB` 2093, `PLAN_FILE` 2094, `plan_info` 2097 | Lee `plan.json` (lo escribe la statusline) o el del plugin sub-meter |
| Ficheros de informes | `recs_file_path` 2169, `write_recs_file` 2175, `digest_path` 2208, `digest` 2214, `write_digest` 2288, `snapshot_recs` 2305 | En `CLAUDE_HOME/reports`. Semana ISO (`isocalendar`) con `W%02d`. Permisos `0o600` |
| Embudo e historial | `funnel` 2322, `_rec_id` 2365, `dismiss_rec` 2371, `restore_rec` 2384, `attach_history` 2394 | |
| Textos | `fmt_tok` 2916, `insights` 2922 | |
| Panel | `PAGE` 2998-3511 | HTML + CSS + JS, unas 500 líneas. **No se traduce**: ver 4.3 |
| Servidor | `class H` 3513-3626 | Ver sección 6 |
| Actualizaciones | `_ver` 3628, `check_update` 3632, `update_info` 3658 | |
| Bucle de fondo | `loop` 3672 | Ingesta cada 60 s; cada hora: instantánea de recomendaciones, resumen semanal, comprobar versión, refrescar precios. Cada paso con su propio `try` |
| Control | `write_control` 3701, `main` 3710 | `.control` con `{port, pid, token}` y permisos `0o600`; al salir se borra **solo si el token es el nuestro**. Hace `bind` del puerto **antes** de escribir `.control` (una segunda copia falla ahí y no lo pisa) |

## 2. Estructura propuesta del crate

```
rust/
  Cargo.toml
  MIGRACION.md          ← este documento
  assets/page.html      ← el PAGE de tracker.py, extraído (ver 4.3)
  src/
    main.rs             ← subcomandos (serve, ingest, report, digest, statusline, start, install, uninstall, open, restart)
    paths.rs            ← BASE, CLAUDE_DIRS, CLAUDE_HOME, data_dir, variables de entorno
    config.rs           ← clients.json, prices.json, moneda, idioma (Ctx)
    db.rs               ← connect, esquema, migraciones, q()
    ingest.rs           ← _handle, _ingest_file, ingest, input_head, secretos
    prices.rs           ← load_prices, LiteLLM, cost_terms/cost_expr
    pyfmt.rs            ← equivalentes exactos de len(), round(), f"{:.nf}", json.dumps, split()… (sección 5)
    data.rs             ← data(), pace, branches, fixed_cost, plan_info, insights
    recs/               ← una función por recomendación, como en Python
    settings.rs         ← change_settings, apply/undo, read_config
    reports.rs          ← report (CSV/JSON), digest, ficheros de informes
    server.rs           ← HTTP, seguridad, rutas
    background.rs       ← loop, check_update, refresh_prices
    statusline.rs
    start.rs            ← lanzador, lock, modo plugin
    install.rs
  tests/                ← tests de Rust (sección 9.3)
  compare/              ← arnés de comparación Python vs Rust (sección 9)
```

El reparto en módulos es orientativo. Lo que importa es que cada función de Python tenga una equivalente fácil de
encontrar **con el mismo nombre en snake_case**, para que la revisión pueda ir función por función.

## 3. Dependencias (crates)

Comprueba la versión estable actual de cada una al empezar y fíjala en `Cargo.toml`.

| Crate | Para qué | Nota |
|---|---|---|
| `rusqlite` con `bundled` | SQLite | `bundled` compila SQLite dentro: no depende del sistema y se comporta igual en todas partes |
| `serde`, `serde_json` con `preserve_order` | JSON | `preserve_order` es obligatorio: `settings.json` del usuario y el JSON de la API conservan el orden de las claves |
| `fancy-regex` | Expresiones con *lookbehind*/*lookahead* | El crate `regex` no las soporta. `fancy-regex` sí, también de longitud variable (feature por defecto) |
| `regex` (con `bytes`) | Prefiltro de líneas en bytes (`_FIRST_TYPE`, `_WANTED_ANY`) | Para todo lo que no necesite *lookaround*, que es más rápido |
| `chrono` | Fechas, zona horaria local, semanas ISO | |
| `tiny_http` | Servidor HTTP síncrono | Equivale a `ThreadingHTTPServer`; atender cada petición en un hilo o con un pool pequeño. Sin tokio |
| `ureq` con TLS (rustls) | Las dos peticiones salientes: GitHub releases y LiteLLM | Timeout de 5 s y el mismo `User-Agent: tokenometro/<versión>` |
| `getrandom` | Tokens aleatorios (`secrets.token_hex(16)`) | |
| `tempfile` (solo dev) | Tests | |

No hace falta: `clap` (los argumentos son pocos y se leen a mano como en Python, y así se mantiene la misma
tolerancia a argumentos raros), `walkdir` (hay que reproducir el orden exacto de `os.walk`, ver 5.1), `tokio`.

## 4. Decisiones de arquitectura

### 4.1 Un ejecutable, la misma carpeta de datos

- Subcomandos: `tokenometro serve | ingest | report | digest | statusline | start | install | uninstall | open | restart`.
  `serve` es el que hace `tracker.py` sin argumentos.
- **`BASE`** (donde viven `usage.db`, `prices.json`, `prices.local.json`, `clients.json`, `.control`, `update.json`, `install.json`,
  `plan.json`, `prices.litellm.json`, `tracker.log`) es la misma carpeta que hoy:
  `%LOCALAPPDATA%\tokenometro` en Windows y `~/.local/share/tokenometro` en el resto (`start.data_dir()`).
  En Python, `BASE` es "la carpeta de `tracker.py`". En Rust será la carpeta del ejecutable instalado. Para los tests y
  el arnés de comparación, añade una variable `TOKENOMETRO_HOME` que la fije. Es la única variable nueva permitida;
  apúntala en la sección 11.
- Igual que ahora, `install` copia el ejecutable a la carpeta de datos y lo ejecuta desde ahí.

### 4.2 Estado global

En Python hay estado de módulo: `_lock` (reentrante), `_last_ingest`, `_ingest_errors`, `_ingest_warned`, `_schema`,
`_TOKEN`, `_PAGE_TOKEN`, `CLIENTS`, precios y moneda calculados al importar. En Rust:

- un `struct App` con la configuración leída al arrancar (lo que Python calcula al importar el módulo), compartido con `Arc`;
- `Mutex` para la ingesta. `RLock` es reentrante porque `maybe_ingest` llama a `ingest` con el lock cogido; en Rust
  separa la función interna, que asume el lock ya cogido, de la pública, que lo coge;
- idioma y moneda por petición en `Ctx`, nunca globales. En Python `threading.local` hace que dos peticiones a la vez
  no se pisen, y en Rust tiene que pasar lo mismo.

Ojo: en Python, `CLIENTS`, `CUT_DEFAULT`, `EUR_RATE`, etc. **se leen una sola vez al arrancar**. Si cambia `clients.json`,
hay que reiniciar. Rust tiene que hacer lo mismo, no recargar en caliente (eso sería funcionalidad nueva).

### 4.3 El panel HTML no se traduce

- Extrae `PAGE` de `tracker.py` a `rust/assets/page.html` con un script en `rust/compare/` (como hace la CI hoy para
  comprobar el JS) y sírvelo con `include_str!`.
- Sustituciones al servir, iguales que en Python: `__DEFLANG__` → idioma por defecto, `__PAGETOKEN__` → token de página.
- Un test que vuelva a extraer `PAGE` de `tracker.py` y falle si difiere de `assets/page.html`. Así, si alguien toca el
  panel en Python, la versión Rust no se queda atrás sin que nadie se entere.

## 5. Diferencias Python → Rust que rompen la paridad

Esta es la sección más importante: aquí es donde una traducción "que parece correcta" da números distintos. Mete
todos estos equivalentes en `pyfmt.rs`, con tests propios, y úsalos siempre.

### 5.1 Ingesta y ficheros

- **Orden de recorrido.** `os.walk` va de arriba abajo: en cada carpeta procesa **sus ficheros en el orden del
  sistema** (el de `scandir`) y después entra en las subcarpetas, también en ese orden. El orden importa: con
  `INSERT OR REPLACE`, si el mismo `message.id` aparece en dos ficheros (sesiones reanudadas que copian historial), la
  fila final es la del último fichero leído. Usa `std::fs::read_dir`, que devuelve el mismo orden del sistema, y
  reproduce el recorrido a mano. No ordenes alfabéticamente: Python no lo hace.
- `PROJECTS_DIRS` se recorre en orden y se concatena.
- **Leer por líneas en bytes**, no como texto: el offset cuenta bytes. Una línea sin `\n` final está a medio escribir:
  se para ahí y no avanza el offset.
- **Prefiltro**, igual que en Python: si la línea empieza por `{"type":"X"` (regex en bytes con espacios opcionales),
  decide `X`; si no, se busca `"type":"assistant|user"` o `"compact_boundary"`. Si no, la línea se salta **sin**
  parsear el JSON.
- **JSON mal formado o de forma inesperada:** se salta el registro y se sigue (en Python, `ValueError, TypeError,
  AttributeError, KeyError`). En Rust, nada de `unwrap` en los accesos: cada `d.get(...)` que en Python acepta
  `None` o un tipo distinto tiene que aceptarlo también (por ejemplo, `msg.get("content")` puede ser str, lista u otra
  cosa).
- **Detectar ficheros reescritos:** si el tamaño es menor que el offset, o los primeros 256 bytes ya no empiezan igual que
  la `head` guardada (comparando solo la longitud de la guardada), se vuelve a leer desde 0.
- **Commit cada 5000 líneas útiles** guardando también el offset en `files`. Un error de SQLite hace `rollback`, se
  devuelve el texto del error y se informa agrupado: una línea por error distinto, `(+N more)`, y solo la primera vez
  (`_ingest_warned`). Un error de E/S del fichero se ignora en silencio.
- `reclassify` solo se ejecuta si entró algo nuevo o es la primera ingesta del proceso.
- **Subagentes:** `sub` es "la ruta contiene `<sep>subagents<sep>`", con el separador del sistema.

### 5.2 Texto y expresiones regulares

- **`len()` cuenta caracteres (code points), no bytes.** `str::len()` en Rust cuenta bytes. Usa
  `s.chars().count()` en todos los sitios donde Python hace `len()` de un texto (`chars` de prompts, `_text_len`,
  `system_chars`, `tools_chars`, `claude_md_chars`, cortes `[:160]`…). Lo mismo al cortar: `v[:lim]` corta por
  caracteres. Nunca cortes un `&str` por índice de byte.
- **`" ".join(v.split())`**: `split()` sin argumentos parte por cualquier espacio Unicode y descarta los vacíos.
  `split_whitespace()` de Rust usa la misma definición de espacio Unicode; compruébalo con un test que incluya
  `\u00a0`, `\u2003`, tabuladores y saltos de línea.
- `str.lstrip()`, `startswith(tupla)`, `in` (subcadena), `.lower()`, `.upper()`: equivalentes directos, pero
  `lower`/`upper` de Python y Rust difieren en algunos casos Unicode raros. Aquí solo se usan sobre códigos (`en`, `EUR`):
  vale `to_ascii_lowercase`.
- **Expresiones regulares:**
  - Con *lookbehind* o *lookahead* (`_SECRET`, `_TASK`, `_GIT_BRANCH`, `_CD`…): `fancy_regex`.
  - Sin ellos: `regex`. Las que en Python son `rb'...'` van con `regex::bytes`.
  - **Sustituciones:** Python escribe `\1`; Rust escribe `${1}`. Usa siempre `${1}` con llaves, porque `$1***`
    se leería como el grupo llamado `1***`.
  - `(?i)`, `\b`, `\w`, `\d`, `\s` son Unicode en los dos lados; compruébalo con casos con tildes.
  - `fancy_regex` puede dar error de *backtracking* en tiempo de ejecución: usa los métodos `try_*` y, si falla,
    comportate como si no hubiera coincidencia, salvo en `_SECRET`, donde un fallo debe enmascarar el valor entero
    (es más seguro que dejar escapar un secreto; apúntalo en la sección 11).

### 5.3 Números

- **`round(x)` y `round(x, n)` de Python redondean al par** (`round(2.5) == 2`) sobre el valor binario exacto.
  `f64::round()` de Rust redondea alejándose del cero. Usa `round_ties_even()` para `round(x)`. Para `round(x, n)`,
  formatea con `format!("{:.n$}", x)` y vuelve a parsear (Rust también formatea sobre el valor exacto). Compruébalo con
  tests de casos frontera (`0.125`, `2.675`, `0.5`, `1.5`, negativos).
- `round(x)` sin decimales devuelve un **entero** en Python, así que en el JSON sale `12` y no `12.0`. El arnés compara
  números ya parseados, pero el CSV y el Markdown sí lo ven: reprodúcelo.
- **`f"{v:.1f}"`**: equivale a `format!("{:.1}", v)`. `fnum` cambia `.` por `,` en español. `fmt_tok` mezcla `{:.0f}`
  e `int(n)`.
- **División:** `/` en Python siempre da float; `//` es división entera hacia abajo. En Rust, `a / b` entre enteros
  trunca: convierte a `f64` donde Python hace `/`. Ojo a las divisiones entre cero que Python protege con `max(1, …)` o
  `if n else 0`.
- **`repr` de los precios dentro del SQL** (`cost_terms`): `f"inp*{p['input']}"` escribe `4` si el JSON tenía `4`, y
  `15.0` o `0.3` si tenía float. Con `serde_json::Value`, distingue `is_i64()`/`is_u64()` de `is_f64()` y escribe los
  float con el `repr` corto de Python: `ryu` da el mismo número más corto, pero hay que añadir `.0` a los float sin
  decimales y Python usa notación científica a partir de `1e16` y por debajo de `1e-4`. Test: el SQL generado por Rust y
  por Python con el `prices.json` real tiene que ser **idéntico como texto**.
- Los enteros de SQLite pueden ser grandes: usa `i64`.
- `max(score, key=score.get)`: en un empate gana el primero en orden de inserción. `sorted(..., key=...)` es estable.
  `sort_by` de Rust también es estable (`sort_unstable_by` no lo es: no lo uses).

### 5.4 JSON

- **`json.dumps` sin argumentos** escribe con separadores `", "` y `": "`. `shape_parts` mide `len(json.dumps(tl,
  ensure_ascii=False))`, así que los caracteres de las definiciones de herramientas dependen de ese formato exacto.
  Implementa un `serde_json::ser::Formatter` propio que escriba `", "` y `": "`, sin escapar no-ASCII
  (`ensure_ascii=False`) y con el orden original de las claves (`preserve_order`). Test con una herramienta MCP real.
- **Floats en JSON:** Python escribe `1e-05`, `1.0`, `NaN`/`Infinity`; `serde_json` escribe `1e-5` y `1.0`, y no
  admite NaN. El arnés compara valores, no texto, salvo donde el texto se mide o se muestra. Si Python puede producir
  `NaN` o `Infinity` en alguna respuesta, apúntalo en la sección 11.
- **`settings.json`:** `json.dumps(s, indent=2, ensure_ascii=False) + "\n"`. `serde_json::to_string_pretty` usa dos
  espacios y `": "`, igual que Python. Diferencias a comprobar con test: listas y objetos vacíos (`[]`, `{}`), y floats
  como `1.0`. Si el usuario tenía `1.0` en su `settings.json`, tiene que seguir siendo `1.0`.
- `_small_json` y `read_json`: `encoding="utf-8"`. Un BOM al principio hace fallar a Python; Rust debe fallar igual (es
  decir, tratarlo como fichero ilegible), no ser más tolerante.

### 5.5 Fechas y horas

- `local(ts)`: `datetime.fromisoformat(ts.replace("Z", "+00:00")).astimezone()`. Acepta fracciones de segundo de 3 o
  6 cifras y offsets. Pásalo a hora local del sistema con `chrono::Local`. Lo que Python no sepa leer se salta; lo que
  Python sí lea, Rust también. Haz una tabla de casos en un test (`…Z`, `….123Z`, `….123456+02:00`, sin zona horaria,
  basura).
  - **Sin zona horaria:** en Python, `astimezone()` sobre una fecha sin zona la interpreta como hora local. Reprodúcelo.
- `day` es la fecha **local** (`%Y-%m-%d`) y `hour` la hora local: afecta a todas las agrupaciones por día.
- `date.today()` y `datetime.now()` son hora local.
- Semana ISO para los nombres de fichero del resumen semanal: `isocalendar()` → `chrono::Datelike::iso_week()`.
- `strftime('%H:%M')`, nombres de días en la statusline: están escritos a mano en el código; no uses el locale.

### 5.6 Errores

Python usa mucho `except Exception: pass` o un valor por defecto. En Rust, cada sitio así tiene que devolver **el
mismo valor por defecto**, no propagar el error. Tres sitios donde importa especialmente:

- El hook `start` nunca falla ni imprime nada (lo que imprime un hook SessionStart entra en el contexto y cuesta tokens).
  Si algo falla, lo apunta en `start-error.log` y sale con 0.
- Una excepción al atender una petición GET devuelve 500 y el servidor sigue. En POST devuelve 400 o 500 con
  `{"ok": false, "error": ...}` (cortado a 200 caracteres).
- Cada paso del bucle de fondo tiene su propio manejo de errores y escribe en stderr.

### 5.7 Windows

- Consola en cp1252: Python reconfigura stdout y stderr con `errors="replace"`. En Rust la salida es UTF-8. Comprueba que
  `€` y `…` no rompan nada en una consola de Windows.
- `report` y `digest` escriben **bytes**, así que no hay conversión de `\n` a `\r\n`. El CSV ya lleva `\r\n` del módulo `csv`.
- Lanzar el servidor sin ventana y que sobreviva al cerrar la terminal (`start.launch`): Python usa `pythonw.exe` con
  `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`. En Rust, `std::os::windows::process::CommandExt::creation_flags`
  con esas mismas banderas. En Unix, `setsid` (Python: `start_new_session=True`), con stdin `/dev/null` y stdout/stderr al log.
- Permisos `0o600` en `.control` y en los informes: en Windows Python los ignora; haz lo mismo.

## 6. Servidor HTTP: contrato exacto

Escucha **solo en `127.0.0.1:<PORT>`** (por defecto 7878, variable `TOKENOMETRO_PORT`).

**Comprobación de Host** en todas las peticiones (`_local`): el host sin puerto tiene que ser `127.0.0.1`,
`localhost` o `[::1]`. Si no, 403. Esto protege contra *DNS rebinding*. Ojo al parseo de `[::1]:7878`.

| Método | Ruta | Parámetros | Respuesta |
|---|---|---|---|
| GET | `/` | — | El panel, con `__DEFLANG__` y `__PAGETOKEN__` sustituidos. `text/html; charset=utf-8` |
| GET | `/api/data` | `days` (limitado a 1-365, por defecto 7), `client` (si no existe → `all`), `cut` (`AAAA-MM-DD`, si no → por defecto), `cur`, `lang` | JSON de `data()` |
| GET | `/api/session` | `id` que cumpla `[0-9a-f-]{36}`, si no 400 | JSON de `session_detail()` |
| GET | `/api/report.csv` | `month` `AAAA-MM` (si no 400), `by=client`, `client`, `cur`, `lang` | CSV con BOM, `Content-Disposition: attachment; filename="tokenometro-<mes>-<clients\|sessions>.csv"` |
| GET | `/api/clients` | — | JSON: lista de clientes + `otros` |
| GET | `/favicon.ico` | — | 204 |
| GET | `/health` | — | `ok` |
| GET | `/api/quit` | cabecera `X-Tokenometro-Token` = token de `.control` (comparación en tiempo constante) | `bye` y el servidor se para. Si no, 403 |
| POST | `/api/apply`, `/api/undo`, `/api/dismiss`, `/api/restore`, `/api/auto-apply` | cuerpo JSON `{"id": …}` (máx. 4096 bytes), cabecera `X-Tokenometro-Page` = token de página (tiempo constante); si viene `Origin`, su host tiene que ser local | `{"ok": true}`, o 400/500 `{"ok": false, "error": …}`. Token u origen incorrectos → 403; ruta desconocida → 404 |
| — | cualquier otra | — | 404 |

Cabeceras de las respuestas 200: `Content-Type`, `Content-Length` y `Cache-Control: no-store`. Sin registro de
peticiones en stderr (Python silencia `log_message`).

Comprobación de campos del JSON: el panel JS (que no cambia) es el consumidor real. Si a una respuesta de Rust le falta
un campo o tiene otro tipo, el panel se rompe sin dar error. Por eso el arnés compara el JSON entero.

## 7. Plan por fases

Cada fase: implementar, escribir sus tests de Rust, pasar el arnés de comparación de esa fase y marcar las casillas.

### Fase 0: esqueleto
- [x] `rust/Cargo.toml` con las dependencias de la sección 3 y `rust/src/main.rs` con los subcomandos vacíos.
- [x] `pyfmt.rs` con los equivalentes de la sección 5 y sus tests (son la base de todo lo demás).
- [x] Job nuevo `rust` en `.github/workflows/ci.yml`: `cargo fmt --check`, `cargo clippy -- -D warnings` y
      `cargo test` en Ubuntu, macOS y Windows, más el arnés de comparación (sección 9) en Ubuntu. No toques los jobs de Python.
- [x] `rust/target/` en `.gitignore`.

### Fase 1: configuración, esquema e ingesta
- [x] `paths.rs`, `config.rs` (clientes, precios, moneda, idioma), `db.rs` (esquema y migraciones), `ingest.rs`.
- [x] Subcomando `ingest`. La salida de `ingest` es un resumen que usa `data(7)`: hasta la fase 3, compara
      solo la base de datos.
- [x] **Comparación:** volcado de todas las tablas ordenado por clave primaria, Python contra Rust, sobre todos los
      conjuntos de datos de la sección 9.1. Tiene que ser idéntico. Excepción: `files.head`, que también debe coincidir
      porque son los mismos bytes.
- [x] **Compatibilidad cruzada:** Python ingiere la mitad (ficheros truncados a mitad de línea), Rust continúa desde
      esos offsets, y el resultado es igual a una ingesta completa con Python. Y al revés.
- [x] Migración de una base de datos antigua: una `usage.db` sin las columnas `input_head`, `head`, `branch`, `miss` se
      migra igual en los dos.

### Fase 2: informes por línea de comandos
- [x] `prices.rs` (`cost_terms`/`cost_expr`): test de SQL idéntico como texto.
- [x] `report` (CSV y `--json`, `--by client`, `--client`, `--cur EUR`) y `digest` (Markdown y `--json`, con fecha y sin ella).
- [x] **Comparación:** salida byte a byte (CSV y Markdown) y JSON por valores, en inglés y español, USD y EUR.

### Fase 3: `data()`, recomendaciones y textos
- [x] `data.rs`, todas las recomendaciones de `recs/`, `insights`, `funnel`, historial, benchmark, `plan_info`, `read_config`.
- [x] **Comparación:** JSON de `data(days, client, cut)` para `days ∈ {1, 7, 30, 365}` × cada cliente y `all` × `en/es` ×
      `USD/EUR` × dos fechas de corte. Mismas recomendaciones, en el mismo orden, con los mismos campos y textos.
- [x] El resumen que imprime `ingest` ya se puede comparar.

### Fase 4: servidor
- [x] `server.rs` con el contrato de la sección 6, `assets/page.html` y el test que lo compara con `tracker.py`.
- [x] `background.rs`: bucle, `check_update`, `refresh_prices`, `write_digest`, `snapshot_recs`, autopiloto.
- [x] `.control`, bind antes de escribirlo, borrado solo si es nuestro.
- [x] **Comparación:** los dos servidores arrancados sobre la misma copia de datos (cada uno con la suya) y las mismas
      peticiones: `/api/data`, `/api/session` para 20 sesiones, `/api/report.csv`, `/api/clients`, códigos de error
      (Host malo, token malo, `Origin` malo, ruta desconocida, `id` inválido).
- [x] **Aplicar y deshacer:** sobre un `settings.json` con claves en orden raro, comentarios de usuario en campos
      desconocidos y no-ASCII, `apply` + `undo` de cada recomendación aplicable. El fichero resultante y la copia de
      seguridad tienen que ser iguales byte a byte a los de Python, salvo la fecha del nombre de la copia.
- [x] El panel se abre en el navegador con Rust y funciona (Playwright: carga, cambia de rango, de idioma y de moneda,
      abre el detalle de una sesión, aplica y deshace una recomendación). Sin errores en consola.

### Fase 5: statusline
- [x] Subcomando `statusline` (y `statusline --tee`).
- [x] **Comparación:** misma salida y mismo `plan.json` (salvo `at`) para una tabla de entradas: sin `rate_limits`, solo
      5h, solo 7d, `resets_at` inválido, porcentaje 0 y 100, ventana recién abierta, `en/es`.
- [x] **Tiempo:** lo ejecuta Claude Code en cada refresco. Mide Python contra Rust (sección 9.4).

### Fase 6: start, install y cli
- [x] `start`: lock con carpeta `.starting` (caduca a los 60 s), modo `--plugin` (sincronizar ficheros), `--restart`,
      parada a través de `/api/quit` con el token, lanzamiento separado de la terminal, rotación del log a 1 MB, espera de
      hasta 3 s a que escuche.
- [x] Precios al actualizar (`start.update_prices`, que también usa `install.py`): `prices.json` se sustituye siempre
      por el del repo y, en modo plugin, un cambio de `prices.json` reinicia el servidor igual que un cambio de código
      (el tipo de cambio solo se lee al arrancar). `prices.local.json` nunca se toca, salvo para crearlo.
- [x] **No se porta** la migración única de 0.7 a 0.8 (`_user_changes`, `SHIPPED_UNTIL_0_7`, `OLD_CURRENCY`, que
      pasa el `prices.json` editado a mano y el bloque `_moneda` a `prices.local.json`). El propio código dice que se
      quita en la 1.0. A cambio, la versión Rust exige venir de una instalación Python 0.8 o posterior, y así se dice
      en las notas de la versión. Si el usuario prefiere portarla, se hace en esta fase.
- [x] Los hooks de instalaciones anteriores a la 0.8.0 apuntan a `start.sh`, que ya no existe en el repo pero sigue
      en la carpeta de datos de quien lo tenía. El instalador Rust los tiene que reconocer como suyos y sustituirlos, igual
      que hace `OURS`.
- [x] `install` / `uninstall`: mismo `settings.json` resultante. **Importante para la transición:** el detector de
      "esto es nuestro" (`ours`, `ours_alone` en `install.py`) tiene que reconocer **también los comandos de las
      versiones Python**, para que instalar la versión Rust sustituya el hook de Python en vez de añadir un segundo.
      Y al revés: `install.py` decide qué es suyo con `OURS = tokenometro[/\\](start\.(sh|py)|statusline\.py)"?(\s|$)`,
      así que un hook como `".../tokenometro/tokenometro" start` **no** lo reconocería, y volver a Python dejaría dos
      hooks. Elige la forma del comando de Rust sabiendo esto y apunta en la sección 11 cómo queda la vuelta atrás
      (por ejemplo, que la última versión Python amplíe `OURS` para reconocer el ejecutable).
- [x] `open`, `restart`.
- [x] **Comparación:** el mismo job que hoy hace la CI ("Installer in a throwaway HOME"), con el ejecutable Rust.

### Fase 7: pruebas de comparación completas y rendimiento
- [x] El arnés entero en verde con todos los conjuntos de datos.
- [x] Informe de rendimiento (sección 9.4) en la sección 10.

### Fase 8: distribución y transición (se decide con el usuario antes de empezar)
Esta fase **no se implementa sin que el usuario elija**. Prepara las opciones con lo que hayas comprobado:

- **Compilar:** workflow de Release que compile para `x86_64`/`aarch64` de Linux (musl, para que no dependa de la
  glibc), macOS (Intel y ARM) y Windows, y suba los ejecutables con su SHA-256 a la GitHub Release.
- **Plugin de Claude Code:** hoy el plugin es el repo clonado y el hook ejecuta `python3 start.py`. Con Rust hay que
  resolver cómo llega el ejecutable al usuario. Opciones a estudiar:
  1. Una rama de distribución con los ejecutables, a la que apunte `marketplace.json` (comprueba en la documentación
     de Claude Code si el marketplace permite fijar rama o ref).
  2. Un script de arranque mínimo (sh + PowerShell) que descargue de la Release el ejecutable de su plataforma la
     primera vez y verifique el SHA-256. Descargar un ejecutable desde un hook es delicado: documenta los riesgos.
  3. Mantener Python como respaldo durante un tiempo: si existe el ejecutable, se usa; si no, `start.py`.
- **pipx:** desaparece o se mantiene solo para la versión Python. Decídelo con el usuario.
- **Avisar a quien ya lo tiene instalado:** `update_info()` ya muestra en el panel "vX.Y disponible" con el comando
  según cómo se instaló. Para el salto a Rust hace falta un aviso con instrucciones de migración (no solo "actualiza")
  y unas notas de versión claras en la Release. La versión Python debe recibir una última actualización que
  muestre ese aviso.
- **Volver atrás:** como la base de datos y la carpeta de datos son las mismas, volver a la versión Python es
  reinstalarla. Compruébalo de verdad en la fase 6.

## 8. Tests de Python que hay que cubrir en Rust

Los 143 tests de `tests/` (en `8de3463`) importan `tracker.py` como módulo y llaman a funciones internas: no se pueden ejecutar
contra Rust. Cada clase se cubre con su equivalente en `rust/tests/`, que use **los mismos datos de entrada y
compruebe lo mismo**. Marca cada una al portarla:

- [x] `test_ingest.py`: `PricesTest`, `CostTest`, `IngestTest`, `SchemaCacheTest`, `ClaudeConfigDirTest`, `ClientsFileTest`, `SecretsTest`, `BranchAndFixedCostTest`
- [x] `test_core.py`: `PlanTest`, `StatuslineForecastTest`, `UpdateTest`, `PriceRefreshTest`, `CliTest`, `I18nTest`, `ApplyTest`, `ReportTest`
- [x] `test_cards.py`: `PausesCardTest`, `ReadsCardTest`, `OpusAgentsCardTest`, `FunnelTest`, `PaceTest`, `NewDetectorsTest`
- [x] `test_benchmark.py`: `BenchmarkTest`, `ExplicitBenchmarkTest`, `BenchmarkReportsTest`
- [x] `test_dynamic.py`: `DynamicTest`
- [x] `test_autopilot.py`: `AutopilotTest`
- [x] `test_server.py`: `DemoAndServerTest`, `InstallerTest`

Portados los 137 casos `test_*` de Python que no son de la migración de precios 0.7→0.8 (los 6 excluidos:
los 5 de `shipped_prices`/`_user_changes` y `test_install_updates_prices_and_keeps_the_local_ones`, que depende
de ese mismo movimiento automático de precios editados a `prices.local.json`). Cada caso tiene una función Rust con
el mismo nombre en `rust/tests/test_*.rs` (7 unitarios propios + 138 de integración = 145 tests: los 137
equivalentes y `test_fixed_cost_parts_sort_by_rounded_tokens_keeping_insertion_order`, añadido para el desempate
de `fixed.parts`).

`tests/support.py` tiene los generadores de registros (`record`, etc.): tradúcelos a un módulo de ayuda en `rust/tests/`.

## 9. Pruebas de comparación (el arnés)

El arnés vive en `rust/compare/` y **se escribe en Python**: así puede importar `demo.py` para generar datos y
ejecutar el `tracker.py` original sin tocarlo. Un único punto de entrada:

```
python rust/compare/compare.py --rust rust/target/release/tokenometro [--fase N] [--datos demo,edge,real]
```

Lo que hace:

1. Crea una carpeta temporal por conjunto de datos, con un `HOME` falso y dos carpetas de aplicación, una para Python y
   otra para Rust, con el mismo `prices.json`, `prices.local.json` y `clients.json`.
2. Fija el entorno de los dos procesos igual: `HOME`/`USERPROFILE`, `TZ` (prueba al menos `UTC`, `Europe/Madrid` y
   `America/Los_Angeles`, porque el día local cambia las agrupaciones), sin variables `TOKENOMETRO_*` salvo las que
   ponga el arnés, y `TOKENOMETRO_UPDATE_CHECK=0` y `TOKENOMETRO_PRICE_REFRESH=0` para que nadie salga a internet.
3. Ejecuta lo mismo en los dos y compara (ver la tabla).
4. Imprime un **resumen corto en JSON**: por comprobación, `ok` o la primera diferencia con su ruta
   (`recs[3].metric: 12.5 != 12.4`). Nunca el volcado entero.

### 9.1 Conjuntos de datos

| Nombre | Origen | Para qué |
|---|---|---|
| `demo` | `demo.generate(home, seed)` con 3 semillas | Un mes de sesiones variadas: subagentes, compactaciones, títulos, MCP, lecturas grandes |
| `edge` | Ficheros escritos a mano por el arnés | Líneas a medias, JSON roto, `content` con tipos raros, timestamps sin zona, ids repetidos entre ficheros, ficheros reescritos (más cortos o con otra cabecera), registros enormes con `"type":"user"` dentro del payload, no-ASCII y emojis en prompts y rutas, secretos de todos los patrones de `_SECRET`, comandos git con ramas raras, `CLAUDE_CONFIG_DIR` con varias carpetas |
| `real` | Copia **local** del historial del usuario (`~/.claude/projects`) | La prueba de verdad. **Nunca se sube al repo ni sale del equipo**: el arnés la copia a la carpeta temporal y borra la copia al terminar |

### 9.2 Qué se compara

| Comprobación | Cómo | Tolerancia |
|---|---|---|
| Base de datos | Volcado de cada tabla ordenado por clave primaria | Idéntica |
| SQL de coste | Texto de `cost_expr` con el `prices.json` real | Idéntico |
| `report` CSV / `digest` Markdown | Bytes | Idénticos |
| `report --json` / `digest --json` / API | JSON parseado, comparado recursivamente | Floats con diferencia relativa ≤ 1e-9; enteros, textos, orden de listas y conjunto de claves: idénticos |
| Respuestas HTTP | Código de estado, `Content-Type`, cuerpo | Se ignoran `Date` y `Server` |
| `settings.json` tras aplicar y deshacer | Bytes | Idéntico (salvo la fecha del nombre de la copia) |
| statusline | stdout y `plan.json` | Idénticos salvo `at` |
| Compatibilidad cruzada | Python → Rust → Python sobre la misma `usage.db` | Igual que con una sola versión |

Se excluyen de la comparación, porque son aleatorios: `_PAGE_TOKEN` (dentro del HTML), el token de `.control` y el `pid`.

**La hora actual.** `data()` usa `date.today()` y la hora actual (sesiones "en directo" de los últimos 20 minutos, el día
de hoy, el ritmo). El arnés ejecuta las dos versiones seguidas sobre datos generados respecto a "ahora", y repite la
comparación si entre una y otra se ha cruzado la medianoche o ha cambiado el minuto en un caso sensible. No se añade
ninguna variable para falsear la hora en el Python.

### 9.3 Tests de Rust

- Unitarios en cada módulo para `pyfmt.rs` y para los casos de la sección 5.
- En `rust/tests/`, los equivalentes de los tests de Python (sección 8).
- `cargo test` no necesita Python. El arnés sí, y se ejecuta aparte.

### 9.4 Rendimiento

Este es el informe que justifica la migración. Mídelo en la máquina del usuario con el conjunto `real` y en la CI con
`demo`. Cada medida, 5 veces, con la mediana:

| Medida | Cómo |
|---|---|
| Ingesta en frío | `ingest` con la base de datos vacía |
| Ingesta incremental | `ingest` sin cambios y con un fichero nuevo de 1.000 líneas |
| `/api/data?days=30` | Latencia con el servidor ya caliente |
| Memoria del servidor | RSS tras arrancar y tras 10 peticiones a `/api/data` |
| statusline | Tiempo de una ejecución completa |
| Arranque del hook | `start` cuando el servidor ya está escuchando (el caso de cada sesión) |
| Tamaño | Tamaño del ejecutable de release |

## 10. Resultados (lo rellena la IA que migra)

Por fase: fecha, commit, resumen JSON del arnés y diferencias aceptadas con su motivo.

Resultados medidos en Windows 11 x64 (Python 3.12.10, rustc/cargo 1.99.1, cargo release), rama `feature/rust`
sobre `8de3463` + `c6da94a`. Commits de la migración en `feature/rust`: `3cf8510` (port completo, tests y arnés),
`dfdc2b4` (CI también en `feature/rust`), `011cf9c` (arreglo de compilación Unix) y el commit que actualiza este
documento; rama subida a `origin` y jobs `rust` de GitHub Actions en Ubuntu, macOS y Windows.

### Fase 0 — esqueleto
- `rust/Cargo.toml` con versiones fijadas: rusqlite 0.44.0 (`bundled`), serde 1.0, serde_json 1.0.157 (`preserve_order`),
  fancy-regex 0.21.0, regex 1.13.2, chrono 0.4.46, tiny_http 0.12.0, ureq 3.6.0, getrandom 0.4.4; dev: tempfile 3.27.0.
- `pyfmt.rs` y `timeutil.rs` con tests propios (redondeo al par, `repr` de floats, `json.dumps` con separadores y
  escapes de Python, `len()` por caracteres, `split()` Unicode, fechas ISO/Z/fracciones/offset/sin zona).
- Job `rust` en `.github/workflows/ci.yml`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test` en Ubuntu/macOS/Windows; en Ubuntu además `extract_page.py --check` y el arnés. `rust/target/` en
  `.gitignore`. Como la CI original solo se dispara en `main`/`develop` o en `pull_request`, se añadió `feature/rust`
  a `on.push.branches` para poder verificar esta rama por push (se puede quitar al abrir el PR; `pull_request` ya corre).
- `cargo fmt --check` OK · `cargo clippy --all-targets -- -D warnings` OK · `cargo test` 145 tests OK
  (7 unitarios + 138 de integración: los 137 equivalentes uno a uno a los casos Python no excluidos, más el
  desempate de `fixed.parts`).

### Fase 1 — configuración, esquema e ingesta
- `paths.rs`, `config.rs`, `db.rs`, `ingest.rs`, `prices.rs`; subcomando `ingest`.
- Arnés fase 1: volcado de todas las tablas ordenado por PK idéntico entre Python y Rust en `demo` (semillas 7/11/23),
  `edge` y `real`, en UTC, Europe/Madrid y America/Los_Angeles; incluye segunda ingesta, compatibilidad cruzada
  Python→Rust y Rust→Python con ficheros cortados a mitad de línea, y migración de una `usage.db` antigua sin
  `input_head`/`head`/`branch`/`miss`. Resumen del arnés fase 1: `{"ok": true}` en todos los casos.
- El resumen que imprime `ingest` se comparó con Python normalizando solo el tiempo transcurrido (`X.Xs`): idéntico
  (incluidas las viñetas de `insights` y avisos de `unpriced`) en español.

### Fase 2 — informes por línea de comandos
- `prices.rs` (`cost_terms`/`cost_expr`, LiteLLM); test de SQL idéntico como texto.
- `report` (CSV y `--json`, `--by client`, `--client`, `--cur EUR`) y `digest` (Markdown y `--json`, con fecha y sin
  ella): CSV y Markdown idénticos byte a byte; JSON igual por valores, en inglés/español y USD/EUR (`{"ok": true}` en
  `fase2/*/report` y `fase2/*/digest` para los tres conjuntos y zonas).

### Fase 3 — `data()`, recomendaciones y textos
- `data.rs`, `recs.rs`, `settings.rs`: todas las tarjetas con sus textos, `insights`, `funnel`, historial, benchmark,
  `plan_info`, `read_config`, `model_fit`, aplicaciones y deshacer, autopiloto.
- Arnés: JSON de `data(days, client, cut)` para `days ∈ {1,7,30,365}` × todos los clientes y `all` × `en/es` ×
  `USD/EUR` × dos fechas de corte, más `/api/session` de 20 sesiones y `/api/clients`, comparado recursivamente
  (tolerancia relativa 1e-9; se ignora solo `generated`, el reloj de pared). `{"ok": true}` en los 15 casos
  dataset×zona (5 conjuntos × 3 zonas).

### Fase 4 — servidor
- `server.rs` con el contrato de la sección 6, `assets/page.html` extraído con `rust/compare/extract_page.py`, test
  que lo compara con `tracker.py` (en `cargo test` si hay Python y en la CI) y `background.rs` (bucle, snapshot,
  digest, `check_update`, `refresh_prices`).
- `/api/data`, `/api/session`, `/api/report.csv`, `/api/clients`, `/`, `/health`, `/favicon.ico`, `/api/quit` y
  códigos de error (Host malo, token malo, `Origin` malo, ruta desconocida, `id` inválido, POST inválido): mismo
  estado, `Content-Type`, cabeceras relevantes y cuerpo.
- Aplicar y deshacer `ctx`, `subagent-model`, `ttl-5m`, `ttl-1h` sobre un `settings.json` con orden raro, campos
  desconocidos y no-ASCII: `settings.json` y la copia de seguridad más reciente idénticos byte a byte (el nombre de la
  copia lleva la fecha/hora, no se compara). `.control` se borra al parar y solo si el token es el propio.
- Panel comprobado con un servidor Rust real en navegador headless (capturas): carga, cambio de rango (30 días),
  idioma (ES), moneda (EUR), detalle de una sesión, aplicar y deshacer una recomendación, sin errores de consola.
  No había Playwright instalado en la máquina, así que la comprobación se hizo con el navegador headless del harness
  de capturas en lugar de con Playwright.
- Casos de borde nuevos del conjunto `edge` (transcripts + comprobaciones HTTP `edge-days`): `days=1_0`, dígitos
  Unicode (`١٠`), entero enorme (100 cifras), `+7`, `" 7 "`, `-5`, `0` y vacío se comparan por JSON; `1__0`, `_10`
  y `7_` comparan también el cuerpo de error HTML (normalizando solo el bloque `<style>` opcional de versiones
  nuevas de Python). Resultado: `serve/edge/*/edge-days` en verde en las tres zonas y en CI Ubuntu.
- El detalle de estos seis casos de borde y su igualación con Python está en la sección 11.

### Fase 5 — statusline
- Subcomando `statusline` (y `--tee`). Arnés con `resets_at` como timestamp Unix (formato real de Claude Code):
  sin `rate_limits`, solo 5h, solo 7d, `resets_at` inválido/ausente/enorme, porcentaje 0/100, ventana recién abierta,
  porcentaje como texto, ambos límites, en/es y `--tee`: stdout y `plan.json` idénticos salvo `at`.
  `{"ok": true}` en las tres zonas (`statusline/UTC`, `statusline/Europe/Madrid`, `statusline/America/Los_Angeles`),
  también en la CI Ubuntu/macOS con TZ IANA real.

### Fase 6 — start, install y cli
- `start.rs`, `install.rs`, `statusline.rs`, `main.rs`: lock `.starting`, modo `--plugin` con sincronización de
  ejecutable/docs y precios (un cambio de ejecutable o `prices.json` reinicia; `prices.local.json` nunca se toca),
  `--restart`, parada por `/api/quit` con el token, lanzamiento desacoplado, rotación del log a 1 MB, espera hasta
  3 s, `open`/`restart`.
- `install`/`uninstall`: mismas claves/estructura de `settings.json` (normalizando solo la cadena del comando propio),
  copia de seguridad, poda a 3 copias, `statusline-taken`, ajustes inválidos intactos, `prices.local.json` igual al de
  Python, `install.json`, reconocimiento de hooks Python antiguos (`start.py`/`start.sh`/`statusline.py`) para que
  instalar Rust sustituya el hook de Python en vez de duplicarlo. `py→rust`: un solo hook; el arnés y el ciclo de vida
  de `start` (plugin, reinicio por precios, `--restart`, `/api/quit`, rotación del log) pasan
  (`install/*: ok` en los 7 bloques).
- Job de CI equivalente ("Installer in a throwaway HOME") ejecutado en el arnés con el ejecutable Rust: OK.

### Fase 7 — pruebas de comparación completas y rendimiento
- Ejecución completa del arnés con todos los conjuntos (`demo` semillas 7/11/23, `edge`, `real`) en las tres zonas
  horarias: `{"ok": true, "phase": 7, "checks": 209}` (209 comprobaciones, 0 fallos; incluye `ingest-count` por
  caso, `edge-days` de HTTP en `edge` y los 7 bloques del instalador/ciclo de vida).
- Equivalencia de tests: los 137 casos `test_*` de Python no excluidos tienen una función Rust con el mismo nombre
  y las mismas entradas/comprobaciones (`rust/tests/test_*.rs`), 137 + 7 unitarios = 144 tests en verde, más
  `test_fixed_cost_parts_sort_by_rounded_tokens_keeping_insertion_order` (145 en total) y el caso de dos servidores
  MCP con 14.75/15.25 tokens en la forma de `edge` (ambos redondean a 15 y conservan el orden de inserción). Los 6
  casos excluidos son los de la migración única de precios 0.7→0.8 descrita en la sección 11.
  - `test_the_schema_is_checked_once_per_database_and_version` cuenta las DDL con
    `db::ENSURE_SCHEMA_CALLS` (`AtomicUsize`): 1 tras dos conexiones, 2 cuando otro proceso cambia el esquema y 3
    tras borrar la base de datos, igual que el contador de `_ensure_schema` de Python.
  - Los avisos de stderr se capturan con un `Write` inyectado: `ingest::ingest_with` (una sola línea
    `ingest error: …s.jsonl: boom` en dos ingestas) y `recs::auto_apply_with` (`auto-apply error (ctx)`,
    `auto-undo error (ctx)` en los tres tests del autopiloto); los envoltorios públicos siguen escribiendo a stderr.
- CI de GitHub Actions en verde para el commit `abfba4f` (run `50711824362`): `Rust ubuntu-latest`,
  `Rust macos-latest` y `Rust windows-latest`, con `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`
  y `cargo test`; en Ubuntu además `extract_page.py --check` y el arnés completo `demo,edge` (3 zonas horarias).
  En Linux/macOS se comprobó de verdad `TZ=Europe/Madrid` (incluido el hueco DST del conjunto `edge`); en Windows
  las zonas IANA del arnés quedan en UTC por el runtime C, igual que en Python, y el arnés usa `TZ` para que ambos
  procesos coincidan. El commit que actualiza este documento solo cambia `rust/MIGRACION.md`.
- Rendimiento (mediana de 5 ejecuciones; Windows 11 x64; `real` = copia local de `~/.claude/projects`, 303 ficheros,
  412,8 MB; `demo` = semilla 7):

| Medida | `demo` Python | `demo` Rust | `real` Python | `real` Rust |
|---|---:|---:|---:|---:|
| Ingesta en frío | 0,79 s | 0,45 s | 3,44 s | 2,25 s |
| Ingesta incremental sin cambios | 0,25 s | 0,14 s | 0,68 s | 0,48 s |
| Ingesta incremental con fichero nuevo de 1.000 líneas | 0,46 s | 0,33 s | 0,93 s | 0,72 s |
| `/api/data?days=30` (servidor caliente) | 0,585 s | 0,544 s | 1,184 s | 1,040 s |
| Memoria del servidor (RSS tras 10 peticiones) | 53,8 MiB | 15,6 MiB | 65,0 MiB | 19,8 MiB |
| statusline (una ejecución completa) | 0,052 s | 0,016 s | 0,048 s | 0,015 s |
| `start` con el servidor ya escuchando | 0,087 s | 0,015 s | 0,089 s | 0,015 s |
| Tamaño del ejecutable release | — | 10.302.464 B (9,8 MiB) | — | 10.302.464 B (9,8 MiB) |

- Fase 8: **no implementada** (requiere decisión del usuario). Opciones preparadas con lo comprobado:
  1. **Compilar:** workflow de Release que compile `x86_64`/`aarch64` de Linux (musl; `rusqlite bundled` y rustls
     complican el cross sin enlazador musl: usar `cargo-zigbuild` o contenedor musl), macOS Intel/ARM y Windows, y
     publique ejecutables + SHA-256 en la GitHub Release. El binario actual pesa ~10 MB y no depende de Python.
  2. **Plugin de Claude Code:** hoy `hooks/hooks.json` ejecuta `start.py --plugin`; no se ha tocado. Opciones:
     rama de distribución con los ejecutables (verificar si el marketplace permite fijar ref), script de arranque
     mínimo que descargue y verifique SHA-256 la primera vez (riesgo: ejecutar un binario descargado desde un hook),
     o mantener Python como respaldo cuando no exista el ejecutable. El ejecutable Rust ya soporta `start --plugin`.
  3. **pipx:** mantener el paquete Python solo para la versión Python o retirarlo; decide el usuario.
  4. **Aviso a usuarios existentes:** hace falta una última versión Python que muestre instrucciones de migración
     (no solo "actualiza") y notas de Release; `update_info()` de Rust mantiene por ahora los mismos comandos `how`
     que Python para no cambiar el comportamiento observable (ver Hallazgos).
  5. **Volver atrás:** probado Python→Rust (sustituye el hook). Rust→Python con el `install.py` actual deja dos hooks
     hasta ampliar `OURS` (ver Hallazgos); la base de datos y la carpeta de datos son compartidas.


## 11. Hallazgos y decisiones (lo rellena la IA que migra)

Bugs encontrados en el Python (sin arreglar), diferencias inevitables, variables nuevas (`TOKENOMETRO_HOME`) y cualquier
decisión que no esté en este documento. Una línea por punto con fichero:línea y el caso que lo demuestra.

- **Variable nueva `TOKENOMETRO_HOME`** (`rust/src/paths.rs::base_dir`): fija `BASE` (la carpeta de `usage.db`,
  `prices.json`, `clients.json`, `.control`…). En producción `BASE` es la carpeta del ejecutable instalado. Solo la
  usan los tests y el arnés; no se añadió ninguna otra variable.
- **Forma de los comandos del hook/statusLine en Rust** (`rust/src/install.rs::commands`): Windows
  `"<DEST>/tokenometro.exe" start [--port N]` y `"<DEST>/tokenometro.exe" statusline`; Unix
  `"$HOME/.local/share/tokenometro/tokenometro" start [--port N]` y `… statusline`. El instalador Rust reconoce
  tanto los comandos Python (`tokenometro/start.py`, `start.sh`, `statusline.py`) como los Rust.
  **Vuelta atrás:** `install.py` de esta rama (`OURS`, `install.py:32`) no reconoce `tokenometro/tokenometro(.exe)" start`
  ni `… statusline`, así que instalar Python encima de Rust añadiría un segundo hook. La última versión Python debería
  ampliar `OURS` con algo equivalente a `tokenometro(\.exe)?["']?\s+(start|statusline)(\s|$)` antes de publicar Rust;
  `ours_alone` (sigue sin `|`) vale igual. Comprobado en el arnés: Python→Rust deja un solo hook.
- **Sin migración única de precios 0.7→0.8** (`start.py::_user_changes`, `SHIPPED_UNTIL_0_7`, `OLD_CURRENCY` no se
  portan; los tests Python de esa migración no tienen equivalente Rust). Al crear `prices.local.json` por primera vez
  se escribe solo `{"_note": LOCAL_NOTE}` con `indent=1` y salto final; `prices.json` se sustituye siempre que difiera
  y `prices.local.json` nunca se toca si existe. Rust exige venir de una instalación Python 0.8+.
- **Modo plugin Rust** (`start.rs::sync`): sincroniza el propio ejecutable, `clients.example.json`, `README.md`,
  `README.es.md`, `LICENSE` y `prices.json`; un cambio de ejecutable o de `prices.json` reinicia el servidor; el
  servidor arranca como `<DEST>/<ejecutable> serve` (no hay scripts Python que copiar).
- **`install.json` / `update_info`:** `via` se decide igual que en Python ("pipx" si la carpeta de origen contiene
  `site-packages`, si no "git"; "plugin" en modo plugin). Los textos `how` de `update_info()` se conservan idénticos a
  Python (`git pull && python3 install.py`, `pipx upgrade tokenometro && tokenometro install`, `claude plugin update
  tokenometro@tokenometro`) para no cambiar el JSON de `/api/data`; el aviso de migración a Rust queda para la fase 8.
- **Finales de línea en Windows:** Python escribe texto con `os.linesep` (CRLF) al usar `print()` u `open(..., "w")`;
  Rust lo emula en los mismos sitios (`pyfmt::text_newlines`): statusline (stdout y `--tee`), resumen de `ingest` e
  `install`, `settings.json`, `plan.json` no (json.dump de una línea), `digest`/mejoras, `prices.local.json`,
  `update.json`/`prices.litellm.json`. `report`/`digest` por CLI siguen escribiendo bytes (CSV con `\r\n`, BOM solo en
  HTTP), como Python.
- **TZ en Windows:** Python usa el runtime C (MSVCRT) y sí lee `TZ`; `chrono::Local` lo ignora en Windows. `timeutil.rs`
  emula la parte estándar de MSVCRT: los nombres IANA del arnés (`UTC`, `Europe/Madrid`, `America/Los_Angeles`) dan
  offset 0 (como Python en Windows) y los TZ POSIX con offset (`CET-1`, `EST5`…) aplican su hora estándar; no se
  implementan las reglas DST de TZ POSIX con reglas (en Unix/macOS se usa `chrono::Local`, que respeta TZ/IANA/DST
  como Python; la CI Ubuntu las prueba de verdad).
- **JSON no finito / fuera de rango:** `serde_json` rechaza `NaN`, `Infinity` y números como `1e999`; Python `json.loads`
  los acepta. Una línea de transcript con esos literales se salta en Rust (registro omitido) mientras Python podría
  ingerirla; y `val_f` guarda un cálculo no finito como `null` en vez de emitir `NaN`/`Infinity`. No aparece en
  `demo`/`edge`/`real`.
- **Errores de parseo JSON** en `settings.json`/cuerpo POST: mismos códigos HTTP, pero el texto de `error` es el de
  `serde_json`/Rust, no el mensaje de Python (el arnés compara código, `Content-Type` y cuerpo en los casos con error
  conocidos; para JSON mal formado el mensaje no se considera contrato).
- **`_SECRET`:** si `fancy-regex` da error de backtracking en tiempo de ejecución, `input_head` devuelve `"***"` para
  todo el valor en vez de arriesgar un secreto sin enmascarar (5.2). No ocurre con los casos del arnés.
- **Hallazgo Python 1 — `tracker.py:3663` (`_ver` en `update_info`)**: `re.findall` se llama sobre `c.get("latest")`;
  si `update.json` tiene `"latest": 12` (número) lanza `TypeError`. `data()` llama `update_info()` sin `try`
  (`tracker.py:981`), así que `/api/data` responde 500. Rust replica el fallo (devuelve error en `update_info` →
  500) en vez de arreglarlo.
- **Hallazgo Python 2 — `tracker.py:2132` (`plan_info`)**: `float(lim.get("percentUsed") or 0)` está fuera del `try`
  del bucle; un `plan.json` con `"percentUsed": "abc"` (o una lista) lanza `ValueError`/`TypeError` y hace fallar
  `data()` (500). Rust replica el error en lugar de arreglarlo.
- **Hallazgo Python 3 — `tracker.py:2357` (`funnel`)**: si una tarjeta tuviera `sample` con `"days": null`,
  `smp.get("days", 0) < 2` lanza `TypeError` y tumba `data()`. No es alcanzable con las tarjetas internas (siempre
  ponen enteros), pero el patrón `smp.get("days", 0)` no cubre el `null`; Rust lo trata como 0 y no falla.
- **Casos de borde igualados con Python (sección de pruebas pedida en la revisión; todos en `edge`/`edge-days`):**
  - **`days` en `/api/data` (`server.rs::py_days`):** Python `int()` acepta `_` entre dígitos, dígitos decimales
    Unicode, espacios Unicode y signo, y un entero enorme se satura y queda en 365 tras `max(1, min(365, …))`.
    Rust lo replica (acumulador `i128` saturado, bloques Unicode Nd, `_` solo entre dígitos, recorte con
    `py_is_space`); `days=1_0`→10, `days=١٠`→10, 100 nueves→365, `+7`/` 7 `/`-5`/`0` igual que Python y los
    inválidos (`1__0`, `_10`, `7_`) dan 500 con el mismo mensaje de `int()`.
  - **Prompt que empieza por `\x1c<command-` (`pyfmt.rs::py_is_space`/`py_lstrip`, usados en `ingest.rs`):**
    Python `str.lstrip()`/`split()` tratan U+001C–U+001F como espacio y descartan ese prompt; Rust los recorta
    igual (`lstrip` → empieza por `<command-` → no se inserta en `prompts`). También se usa en `join_split_ws`
    (`input_head`).
  - **Rama con acento descompuesto (NFD, p. ej. `n\u0303andu\u0301`):** el `\w` de Python no incluye marcas
    combinantes (`re.fullmatch(r'[\w./-]+', …)` es falso), mientras que el `\w` de `regex` de Rust sí (`\w` incluye
    `\p{M}`). En `data.rs` se sustituyó `\w` por `[\p{L}\p{N}_]` en `_GIT_BRANCH` y `_not_a_branch`: una rama con
    acento descompuesto en un comando git se descarta igual que en Python; el arnés compara `branches` y el
    volcado de la BD.
  - **`{"type":"text","text":["a","b"]}` en `_text_len` (`ingest.rs::text_len`):** Python hace `len()` del valor
    (lista de 2 elementos → 2); Rust ahora cuenta elementos de arrays y claves de objetos (y caracteres de
    strings), y solo trata como error números/booleanos truthy. `tools.result_chars` queda en 2 en ambos.
  - **`{"type":"system","message":"x"}`:** Python solo intenta `message.get(...)` dentro de las ramas
    `assistant`/`user`, así que esta línea cuenta como registrada (`n` de `ingest`) sin escribir nada; Rust
    interpretaba `message` como objeto antes de mirar el tipo y la saltaba. Ahora solo lo hace en esas dos ramas:
    el `ingest-count` del arnés (primera línea del resumen) coincide.
  - **Fecha local sin zona en el hueco DST (`2026-03-29T02:30:00` en Europe/Madrid, `timeutil.rs::local_from_naive`):**
    Python `astimezone()` normaliza hacia delante por el hueco (02:30 → 03:30 con el offset nuevo) en Linux/macOS;
    en Windows con TZ IANA el runtime C da UTC+0 y ambos coinciden. Rust, ante `LocalResult::None`, busca el
    primer offset válido posterior, calcula el anterior y suma esa diferencia a la hora local (mismo instante que
    Python); verificado en la ejecución completa de Ubuntu con `TZ=Europe/Madrid`.
- **Página de error HTML entre versiones de Python (`server.rs::error_html`):** `BaseHTTPRequestHandler` de Python
  3.13+ añade un bloque `<style>` a la página de error que Python 3.12 no tiene. Rust sirve la plantilla sin CSS
  (la de 3.12); el arnés compara estado, `Content-Type`, y cuerpo normalizando solo ese `<style>` opcional. El
  resto del contrato (código, mensaje y explicación) es idéntico; los mensajes de error de JSON mal formado son
  los de `serde_json`, no los de Python.
- **Tests de Python:** los 137 casos no excluidos están portados con el mismo nombre en `rust/tests/` (comprobado
  por nombre); los 6 excluidos son los cinco de `shipped_prices`/`_user_changes` de `InstallerTest` y
  `test_install_updates_prices_and_keeps_the_local_ones`, que depende de mover automáticamente precios editados a
  `prices.local.json` (la migración 0.7→0.8 que no se porta). `test_the_demo_child_processes_get_a_fake_home_on_every_os`
  pertenece a `demo.py`, que no se migra: el test Rust conserva el nombre y comprueba el mismo contrato de entorno
  con un helper del propio test; el arnés aplica el contrato equivalente en `compare.py::base_env`. El cálculo de
  coste de `CostTest` y el benchmark de `BenchmarkTest` usan los mismos precios/entradas y comprueban los mismos
  valores que Python.
- **Orden de `fixed.parts` (`tracker.py:1162` frente a `rust/src/data.rs::fixed_cost`):** Python ordena
  `sorted(({"k": k, "tokens": round(v)} …), key=lambda x: -x["tokens"])`, por el entero ya redondeado y de forma
  estable; Rust ordenaba por el `f64` sin redondear y desempataba con decimales que Python ya no ve (`mcp:t3-code`
  14.75 y `mcp:terminal` 15.25 en `edge`, ambos 15; en `real`, dos servidores con 20 tokens). Corregido con
  `sort_by_key(Reverse(round_int(x.1)))`, que también es estable. Revisadas las demás `sorted(` de `tracker.py`
  (modelos por longitud, `past`, costes, causas/top, rereads por contador, loops, mtime, `caps`, `parts` de
  insights, `recs` por `impact`/estado, cadenas, etc.): todas ordenan por valores enteros, cadenas o `f64` sin
  redondear ya idénticos en ambos lados; `fixed.parts` era el único caso de clave redondeada antes de ordenar.
- **Arnés: `--rust` sin `.exe` en Windows (`compare.py` y `perf.py`):** si la ruta no existe y no acaba en `.exe`,
  el arnés prueba `ruta + ".exe"` antes de dar el error «rust executable not found»; el ejemplo de la cabecera
  `--rust rust/target/release/tokenometro` funciona en Windows y en Unix.
- **Detalles del arnés:** ignora `generated` en `/api/data` y `at` en `plan.json` (reloj de pared); normaliza los
  tokens aleatorios de página/`.control`/`pid`; espera a que terminen las instantáneas de fondo de ambos servidores
  antes de comparar; compara el contenido de la copia de seguridad más reciente (no el número de copias, porque dos
  operaciones dentro del mismo segundo comparten nombre y se pisan, en Python y en Rust); fija
  `PYTHONIOENCODING=utf-8` para capturar texto; en la comparación de `install` normaliza las cadenas de comando
  propias (los comandos Python y Rust son distintos por diseño); compara `ingest-count` (número de registros que
  informa `ingest`, sin el tiempo transcurrido).
- **Observación sobre el rendimiento:** `/api/data?days=30` tarda casi lo mismo en los dos (0,58 vs 0,54 s en demo,
  1,18 vs 1,04 s en real) porque el cálculo está en SQLite; la mejora grande está en ingesta (~2×), memoria (~3,3×),
  arranque del hook/statusline (~6×) y tamaño (un único ejecutable de ~10 MB sin intérprete).


## 12. Cómo se revisará

La revisión (Claude) hará, por fase:

1. Ejecutar `cargo test`, `cargo clippy` y el arnés, y comprobar que el resumen coincide con lo apuntado en la sección 10.
2. Recorrer **función por función** el Python y su equivalente en Rust, con la sección 5 como lista de control.
3. Buscar `unwrap`/`expect` en rutas que en Python toleran datos raros, `str::len()` donde Python hace `len()`,
   `f64::round()`, `sort_unstable`, regex con `\1` y SQL reescrito.
4. Añadir al conjunto `edge` un caso por cada diferencia encontrada, para que no vuelva.

"Terminado" significa: todas las casillas marcadas, el arnés en verde con `demo`, `edge` y `real`, en las tres zonas
horarias, la CI en verde en los tres sistemas, el panel probado en el navegador, y el informe de rendimiento escrito.
