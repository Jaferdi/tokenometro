<h1 align="center"><img alt="Tokenómetro" src="docs/banner.es.svg" width="880"></h1>

<p align="center">
  <b>Mira cuánto cuestan tus sesiones de Claude Code, Codex, OpenCode, Kilo Code, Pi y Command Code, en qué se van los tokens y qué cambiar para gastar menos.</b><br>
  Un solo ejecutable · sin dependencias · tus datos no salen de tu equipo · inglés y español · claro y oscuro
</p>

<p align="center">
  <a href="https://github.com/Jaferdi/tokenometro/releases/latest"><img alt="Última versión" src="https://img.shields.io/github/v/release/Jaferdi/tokenometro?label=versi%C3%B3n&color=B4442F"></a>
  <a href="LICENSE"><img alt="Licencia MIT" src="https://img.shields.io/badge/licencia-MIT-3B55CF"></a>
  <img alt="Rust" src="https://img.shields.io/badge/built%20with-Rust-0A7A67">
  <img alt="Sin dependencias" src="https://img.shields.io/badge/dependencias-ninguna-8A5C00">
  <img alt="Linux, macOS, WSL y Windows" src="https://img.shields.io/badge/funciona%20en-Linux%20%C2%B7%20macOS%20%C2%B7%20WSL%20%C2%B7%20Windows-6D49D6">
</p>

<p align="center">
  <a href="https://github.com/Jaferdi/tokenometro/releases/latest"><b>Descargar</b></a> &nbsp;·&nbsp; <a href="#instalación">Instalación</a> &nbsp;·&nbsp; <a href="#qué-te-da">Qué te da</a> &nbsp;·&nbsp; <a href="#privacidad">Privacidad</a> &nbsp;·&nbsp; <a href="README.md">Read in English</a>
</p>

<p align="center">
  <img alt="Tokenómetro: el gasto de hoy girando entre los dos relojes del plan, las sesiones abiertas con su contexto, las mejoras y el detalle de una sesión" src="docs/demo.es.gif" width="880">
</p>

## Qué te da

<table>
  <tr>
    <td width="50%" valign="top"><b>¿Cuánto estoy gastando?</b><br>El gasto de hoy en un cuentakilómetros, lo que llevas de mes y dónde acabará al ritmo actual. Si un día se dispara, te avisa y nombra la sesión que lo provocó.</td>
    <td width="50%" valign="top"><b>¿Me llegará el plan?</b><br>Dos relojes como los del coche: cuánto has gastado de la ventana de 5 horas y de la semana de tu plan de Claude, cuándo se reinicia cada una y si lo agotarás antes. También los límites de tu plan de Codex. Y, si quieres, un aviso cuando se agote y otro cuando puedas seguir.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>¿Qué debería cambiar?</b><br>Una lista hecha con <i>tus</i> datos y <i>tus</i> ajustes: qué cambiar, cuánto pesa y un prompt listo para pegar.</td>
    <td width="50%" valign="top"><b>¿Ha funcionado?</b><br>Lo que has ahorrado con cada recomendación aplicada desde el panel, y una comparación antes/después de la fecha que elijas, que dice de dónde sale la diferencia.</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>¿Cuánto ha costado esta tarea?</b><br>Coste por rama de git. Si el nombre lleva un ticket, todos los repos que tocaste para él suman una sola tarea.</td>
    <td width="50%" valign="top"><b>¿Por qué salió tan cara esa sesión?</b><br>Entrada, salida y caché por separado, los subagentes, las llamadas más gordas y el modelo más barato que habría bastado.</td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/recommendations-dark.es.png">
        <img alt="Mejoras recomendadas, cada una con su importe y una acción, y una de ellas abierta con su evidencia y su prompt para copiar" src="docs/recommendations-light.es.png">
      </picture>
    </td>
    <td width="50%">
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/sessions-dark.es.png">
        <img alt="Sesiones más caras con una abierta: coste por modelo, tramos, herramientas, subagentes y llamadas más gordas" src="docs/sessions-light.es.png">
      </picture>
    </td>
  </tr>
</table>

<details>
<summary><b>Todas las partes del panel, en detalle</b></summary>
<br>

| | |
|---|---|
| **Hoy y ahora mismo** | El gasto de hoy en un cuentakilómetros y cada sesión abierta con el tamaño de su contexto, lo que lleva gastado, las compactaciones y la parte del plan que se ha llevado. |
| **Tu plan** | Junto al gasto de hoy, un reloj para la ventana de 5 horas y otro para la semana: el % usado, cuándo se reinicia, el tope estimado en € o $ y si al ritmo actual lo agotarás antes de que se reinicie. Si también usas Codex, los límites de su plan salen debajo; al filtrar por Codex pasan a los relojes. |
| **Veces que se agotó el plan** | Cada ventana de tu plan de Claude o de Codex que se agotó en el periodo: cuánto llevabas gastado, cuánto faltaba para el reinicio y qué sesiones y modelos se lo llevaron. |
| **Avisos** | Apagados hasta que los actives en *Preferencias*. Con el panel cerrado, tu sistema te dice cuándo queda un 10 % de una ventana de tu plan de Claude o de Codex (con Claude hace falta [leer el plan](#uso-del-plan-5-horas-y-semana)), cuándo se agota, cuándo puedes seguir y qué ha cambiado en la semana cuando está listo su resumen. Cada cosa, una vez. Llegan mientras Tokenómetro está en marcha, y arranca con Claude Code. |
| **Mejoras recomendadas** | Una lista hecha con *tus* datos y *tu* `settings.json`: qué cambiar, cuánto pesa, cómo comprobar que ha funcionado y un prompt listo para pegarle a Claude. |
| **Ahorro estimado** | Cuánto has ahorrado desde que aplicaste cada recomendación desde el panel, y de qué cambio sale. |
| **Sesiones** | Coste de cada sesión separado en entrada, salida, lecturas y escrituras de caché; el modelo más barato que habría bastado; tramos entre compactaciones, subagentes y las llamadas a herramientas más gordas. El buscador las encuentra en todo el historial por título, carpeta, rama o identificador. |
| **Por rama / tarea** | Coste por rama de git. Si el nombre de la rama lleva un ticket (`feature/7067`, `fix/ABC-123`), todos los repos que tocaste para él suman una sola tarea; si no, igualmente ves el coste por rama. Las sesiones abiertas en una carpeta que contiene varios repos toman la rama de los comandos git que lanzaron (`switch`, `checkout -b`, `push`). |
| **Por nivel de esfuerzo** | Coste, turnos y coste cada 100 turnos de cada modelo en cada nivel de esfuerzo (`medium`, `high`, `max`…), para ver lo que cuesta pedirle que piense más. Para Claude Code, Codex, OpenCode, Kilo Code y Pi. |
| **Por dónde se abrió** | Cuánto se va en sesiones abiertas desde la terminal, la app de escritorio, VS Code, scripts (`claude -p`, `codex exec`) u otro programa. Para Claude Code y Codex. |
| **Ritmo del mes** | Bajo el gasto de hoy: lo que llevas este mes, dónde acabará al ritmo de los últimos 7 días y el mes pasado. Un aviso señala un día fuera de lo normal (más del doble de tu día mediano y por encima de tu percentil 90) y nombra la sesión que lo provocó. |
| **Coste fijo por sesión** | Lo que lleva cada sesión antes de que escribas nada: prompt de sistema, herramientas integradas, cada servidor MCP, skills, agentes, tu CLAUDE.md, el del proyecto, reglas, memoria y lo que añaden tus hooks. Cuánto costó en el periodo, y una tarjeta cuando un servidor MCP se carga en todas partes pero casi no se usa, o cuando hay skills y agentes que no usas. Para Claude Code, Codex y Pi; OpenCode, Kilo Code y Command Code no registran lo que cargan, así que solo sale su total. |
| **Resumen semanal** | Cada lunes un Markdown en `~/.claude/reports/` con el gasto de la semana pasada frente a la anterior, por qué ha cambiado y en qué carpetas, las sesiones y tareas más caras, el coste fijo y las recomendaciones que cambiaron. |
| **Informes** | Un CSV mensual por sesión o por cliente, para compartirlo o repercutirlo a un cliente, desde el panel o por consola. |
| **Antes / después** | Elige la fecha de un cambio (un ajuste nuevo, una costumbre nueva) y verás cuánto más o menos gastas al día desde entonces y por qué: qué parte de la diferencia sale de los mensajes, de los turnos que necesita cada uno, del contexto, de la caché, de lo largas que son las respuestas, de los modelos o de los subagentes, y en qué carpetas. Si hace poco ha subido la mitad o más, la propia página te lo dice arriba. |

</details>

Arriba eliges el periodo, el cliente y, si usas más de uno, el agente. En el botón *Preferencias*, al lado, están la moneda (€ o $), el idioma (inglés o castellano), el tema y los avisos. Al cambiar el idioma cambia también la moneda (castellano en €, inglés en $); puedes elegir la otra a mano. Pulsa una sesión para ver su detalle.

> Sin relación con Anthropic. Claude y Claude Code son marcas de Anthropic.

## Instalación

No necesita nada más: es un único ejecutable (sin Python ni Node). Linux (x86_64, aarch64), macOS (Intel, Apple Silicon) y Windows (x86_64).

1. Descarga el archivo de tu sistema desde la [última release](https://github.com/Jaferdi/tokenometro/releases/latest) y compruébalo con `SHA256SUMS`. Con [GitHub CLI](https://cli.github.com/) puedes comprobar además que lo compiló el flujo de release de este repositorio: `gh attestation verify <fichero> --repo Jaferdi/tokenometro` (releases posteriores a la 0.9.0).
2. Descomprímelo y ejecuta, desde la carpeta descomprimida:

```bash
./tokenometro install               # instala el hook y lo levanta (en Windows: .\tokenometro.exe install)
./tokenometro install --statusline  # además muestra el % del plan en la statusLine
```

> [!TIP]
> **¿Quieres verlo antes?** `./tokenometro demo` abre el panel con un año de sesiones inventadas, sin instalar nada. No lee ni cambia tus datos, y lo borra todo al pararlo con Ctrl+C.

El instalador:

1. Copia el ejecutable y `prices.json` a `~/.local/share/tokenometro` (en Windows, `%LOCALAPPDATA%\tokenometro`).
2. Añade en `~/.claude/settings.json` un hook `SessionStart` que levanta el panel al abrir Claude Code. Antes guarda una copia: `settings.json.bak-tokenometro-<fecha>`.
3. Lee el histórico (la primera vez tarda un poco) y abre el servidor en http://127.0.0.1:7878.

El comando `tokenometro` también hace `open`, `restart`, `report`, `digest` y `uninstall` (`tokenometro help`).

El instalador no añade `tokenometro` al `PATH`: llámalo por su ruta completa, `~/.local/share/tokenometro/tokenometro` (en Windows, `& "$env:LOCALAPPDATA\tokenometro\tokenometro.exe"` en PowerShell).

El panel solo responde al navegador que tiene su clave, porque otras cuentas del equipo también llegan a `127.0.0.1`. Ábrelo una vez con `tokenometro open`; a partir de ahí el marcador funciona en ese navegador.

**En Windows puedes hacer doble clic en `tokenometro.exe`**: hace lo mismo que `install` (sin `--statusline`), abre el dashboard en el navegador y cierra su propia consola. Solo se queda abierta si algo falla.

**Si vienes de la versión en Python** (git clone, pipx o plugin): descarga el ejecutable y ejecuta `tokenometro install`. Sustituye los hooks antiguos sin duplicarlos, para el servidor Python si lo encuentra en el puerto y reutiliza tu `usage.db`. Después quita la copia vieja (`pipx uninstall tokenometro` o `/plugin uninstall tokenometro@tokenometro`).

**SmartScreen en Windows y Gatekeeper en macOS**: el ejecutable no está firmado. En Windows, si SmartScreen dice *Windows ha protegido tu PC*, pulsa **Más información → Ejecutar de todos modos**. En macOS, tras descomprimirlo ejecuta `xattr -d com.apple.quarantine ./tokenometro` o, tras el primer intento bloqueado, permítelo en Ajustes del Sistema → Privacidad y seguridad → Abrir igualmente. Siempre puedes comprobar la descarga con `SHA256SUMS`.

**Actualizaciones**: cuando sale una versión nueva, el panel muestra *vX.Y disponible* bajo la barra de arriba. Descarga el ejecutable nuevo y ejecuta otra vez `tokenometro install`. Para enterarte por correo, en GitHub *Watch → Custom → Releases*.

Para quitarlo: `tokenometro uninstall` (quita el hook, nuestra statusLine y el nombre de los avisos en el registro de Windows; los datos se quedan hasta que borres la carpeta).

## Privacidad

- Solo lee `~/.claude/projects/**/*.jsonl`, `~/.config/claude/projects` si existe, o las carpetas de `CLAUDE_CONFIG_DIR` (separadas por comas). Para sus recomendaciones lee además `settings.json`, `CLAUDE.md` y lo que este importa, los hooks y agentes de tus plugins, y qué más trae cada plugin (solo qué ficheros tiene y las claves de su manifiesto). Dentro de WSL lee también la de Windows (`C:\Users\<tú>\.claude`) si solo un usuario de Windows la tiene. Y, si existe, la última lectura del plugin sub-meter.
- Para saber de qué repositorio es cada carpeta, mira si hay un `.git` en ella o en las de encima; en un worktree lee la línea de ese fichero que dice dónde está el repositorio.
- Si también usas Codex, lee sus sesiones de `~/.codex/sessions` y `~/.codex/archived_sessions` (o de `CODEX_HOME`; dentro de WSL también el `.codex` de Windows con la misma regla), los títulos de los hilos de `session_index.jsonl` y tres claves de primer nivel de `config.toml` (`model`, `model_reasoning_effort`, `model_auto_compact_token_limit`), nunca sus tablas.
- Si también usas OpenCode, lee sus sesiones de `opencode.db` y `opencode-*.db` en `~/.local/share/opencode` (o de `XDG_DATA_HOME`, o del fichero de `OPENCODE_DB`; dentro de WSL también la de Windows con la misma regla). Los abre en solo lectura y solo consulta las tablas de sesiones, mensajes y sus partes, nunca las de credenciales ni `auth.json`. No lee las versiones de OpenCode que guardaban cada sesión en ficheros JSON.
- Si también usas Kilo Code, lee del mismo modo sus sesiones de `kilo.db`, `kilo-*.db` y `opencode-*.db` en `~/.local/share/kilo`, con `KILO_DB` en lugar de `OPENCODE_DB`. Lo que hiciste con su extensión antigua no se cuenta, porque Kilo Code trasladó esas tareas sin sus tokens; lo que les añadas ahora, sí.
- Si también usas Pi, lee sus sesiones de `~/.pi/agent/sessions` (o de `PI_CODING_AGENT_DIR`; dentro de WSL también las de Windows con la misma regla) y de la carpeta que indiques en `PI_CODING_AGENT_SESSION_DIR` o como `sessionDir` en su `settings.json`.
- Si también usas Command Code, lee sus sesiones de `~/.commandcode/projects` (dentro de WSL también las de Windows con la misma regla).
- El filtro de agente muestra los agentes con sesiones en el periodo, todos juntos o de uno en uno, cada uno con sus tarjetas de mejoras; `report --agent NOMBRE` hace lo mismo en el CSV (`claude`, `codex`, `opencode`, `kilo`, `pi` o `commandcode`).
- Escucha en `127.0.0.1`: el panel no es accesible desde fuera de tu equipo.
- Tus datos no salen de tu equipo: todo queda en `~/.local/share/tokenometro/usage.db` (SQLite).
- Los avisos van a tu sistema, no a ningún servicio: con PowerShell en Windows y dentro de WSL, con `osascript` en macOS y con `notify-send` en Linux. Windows pide un nombre para mostrarlos, y el primero lo escribe en el registro (`HKCU\Software\Classes\AppUserModelId\Tokenometro`).
- Sus peticiones a internet, las dos a GitHub y sin enviar nada tuyo (GitHub ve tu IP, como en cualquier visita):
  - una vez al día pregunta cuál es la última versión (`api.github.com/repos/Jaferdi/tokenometro/releases/latest`). Se apaga con `TOKENOMETRO_UPDATE_CHECK=0`;
  - solo si usas un modelo que `prices.json` no conoce, una vez al día descarga [la lista pública de precios de LiteLLM](https://github.com/BerriAI/litellm) y se queda con el precio de esos modelos, en vez de valorarlos a `_default`. Tu `prices.json` siempre manda y el panel avisa de qué precios salen de ahí. Se apaga con `TOKENOMETRO_PRICE_REFRESH=0`.
- En «Llamadas más gordas» enmascara lo que parezca un secreto, pero el panel muestra trozos de tus comandos y rutas: no lo compartas en capturas sin mirarlo.

## Qué significa «€ eq.»

Es lo que costarían esos tokens a tarifa API (`prices.json`). Con suscripción no pagas eso, pero sirve para comparar sesiones y ver qué pesa. Con API es, aproximadamente, tu factura: no se modelan las búsquedas web, el recargo por inferencia en EE. UU., las iteraciones extra de herramientas del servidor (consejero, respaldos), el modo rápido (cuesta el doble), Batch ni Haiku 5.5 por encima de 100K tokens de prompt. En Bedrock, Vertex o Foundry cada proveedor pone su precio: pon los tuyos en `prices.local.json`. Un modelo sin precio cuesta lo que su agente apuntó en cada petición, si lo hizo (OpenCode, Kilo Code, Pi y Command Code lo hacen). Un cero solo cuenta si el nombre del modelo dice que es gratis: los agentes también lo apuntan con una suscripción o cuando no saben el precio. Los cálculos se hacen en dólares, que es la tarifa oficial, y se pasan a euros al mostrarlos con el cambio de `prices.json`.

## Mejoras recomendadas: cómo se calculan y cómo evolucionan

Cada tarjeta sale de una regla que cruza tus datos del periodo con tu configuración real (`settings.json`, hooks y plugins activos). Solo aparece si la regla tiene algo que decir. Lleva:

- **Estado**: *Pendiente* (no está aplicada), *Aplicada · revisar* (está aplicada pero los datos no mejoran), *Aplicada · funciona* (aplicada y se nota) o *Informativa*.
- **Impacto**: importe aproximado del periodo y cómo se ha calculado.
- **Métrica e historial**: cada hora se guarda una foto diaria de todas las tarjetas (`recs_hist`). De ahí salen los cuadritos de los últimos 14 días, «pendiente desde…» o «bien desde…» y la tendencia frente a hace 7 días. Si una tarjeta cambia mientras miras el panel, parpadea.
- **Antes / después**: algunas reglas comparan con la fecha de corte. Hasta tener 7 días desde el corte la tarjeta sale «En observación», porque con menos días el tipo de tarea pesa más que el cambio.
- **Pausas**: la tarjeta de pausas largas compara qué parte de tu gasto se va en pausas, no dólares por semana (los dólares engañan cuando el gasto total cambia mucho). Con el hook puesto cuenta como que funciona una semana después si las pausas pesan menos de la mitad que antes, o menos del 1 % de tu gasto.
- **Con qué**: herramientas o ajustes que existen y compensan para resolverlo.
- **Aplicar**: cuando el arreglo es un solo ajuste (`autoCompactWindow`, `CLAUDE_CODE_SUBAGENT_MODEL`, `promptCacheTtl`), la tarjeta trae un botón *Aplicar*. Guarda una copia fechada de `~/.claude/settings.json`, cambia solo esa clave y, desde el día siguiente, enseña la métrica de la tarjeta antes y después. *Deshacer* devuelve el valor anterior, salvo que lo hayas cambiado a mano después.
- **Benchmark**: automático para toda tarjeta aplicada (dejó de estar *pendiente*, a mano o con *Aplicar*). Compara el impacto de la tarjeta (el dinero que dice que se desperdicia) en los 14 días anteriores al cambio con los días desde entonces, usando las fotos diarias; el día del cambio es el que se aplicó o el primero en que dejó de estar pendiente. Cuanto más bajo, mejor: a los 7 días pone *funciona* (baja un 25 % o más), *sin cambio claro* o *no mejora*; antes, *midiendo*. La línea sale en la tarjeta, en el fichero de mejoras y en el informe semanal. No hay nada que comprobar a mano.
- **Ahorro estimado**: al principio de *Mejoras recomendadas* se suma lo que han ahorrado los cambios aplicados desde el panel. Por cada uno que el benchmark da por bueno, es la séptima parte de la bajada semanal por los días que han pasado desde el cambio, elijas el periodo o el cliente que elijas. Los que aún se están midiendo no suman, y los que han ido a peor salen en la lista pero no se restan.
- **Piloto automático (opcional, apagado por defecto)**: actívalo con el interruptor que hay junto al título *Mejoras recomendadas*, o con `TOKENOMETRO_AUTO_APPLY=1` como valor por defecto mientras no toques el interruptor. Aplica solo los arreglos de un clic (`autoCompactWindow`, `CLAUDE_CODE_SUBAGENT_MODEL`, `promptCacheTtl`) cuando pasan el filtro de *En estudio*, de una en una: nada nuevo mientras haya algo aplicado en los últimos 7 días. Decide el benchmark: lo que mejora se queda; lo que no (*sin cambio claro* o *no mejora*) se deshace y no se vuelve a intentar. Si deshaces una a mano, se respeta. Puedes apagarlo cuando quieras; lo que ya aplicó se queda hasta que lo deshagas.
- **Solo lo que se sostiene**: un hallazgo se recomienda cuando aparece 3 de los últimos 7 días y ahorra lo suficiente para *tu* gasto (el 1 % semanal, entre 0,25 y 2 USD). Mientras, espera en *En estudio* diciendo qué le falta. *No aplica* oculta una tarjeta hasta que su coste se duplica; *Recuperar* la devuelve.
- **Prompt**: el texto para pedírselo a Claude se guarda en `~/.claude/reports/mejoras-AAAA-MM-DD.md` (`improvements-…` en inglés) y se copia con «Copiar prompt».

Reglas actuales: contexto demasiado grande y compactaciones, retomar sesiones tras pausas largas (reescribe la caché), subagentes con Opus, lecturas de ficheros enormes, ver el contexto en la barra de estado (solo si no tienes ya statusLine o un plugin que lo enseñe), salida del modelo (solo si pasa del 25 % del coste), modelo rentable, servidores MCP cargados y casi sin uso, skills y agentes que se cargan y no se usan (Claude Code y Codex), la caché rehecha sin pausa (por causa: cambio de modelo, contexto recortado cerca del límite o sin causa visible), salidas enormes de herramientas que se arrastran turno tras turno, si te compensa la caché de 5 minutos o la de 1 hora según cómo pausas (simulado sobre tus propias peticiones, se aplica con un clic), una herramienta que falla tres o más veces seguidas, un CLAUDE.md global demasiado pesado para algo que se lee en cada turno y el mismo fichero grande leído otra vez en una sesión.

Además hay un **escaneo dinámico**, que no es una regla fija: tramos de tus propios datos (proyecto, rama, cliente) cuyo coste por turno principal destaca frente al resto se convierten en tarjetas, que dicen qué componente (escrituras de caché, lecturas de caché, salida, entrada sin caché) explica la diferencia y llevan el benchmark de siempre (últimos 7 días frente a los 21 anteriores). Qué tramos salen depende de tus datos y cambia con ellos; el id de la tarjeta es estable por tramo, así que el filtro de estudio, el historial y *No aplica* funcionan como con cualquier otra tarjeta.

Límites: son heurísticas sobre tus registros. No saben si una sesión necesitaba de verdad más contexto o un modelo mayor; dicen dónde mirar.

## Modelo rentable por sesión

Para cada sesión con Opus mira qué hizo:

| Si… | Sugiere |
|---|---|
| no editó código, ≤ 10 turnos y costó menos de 2 $ | Haiku |
| no editó código | Sonnet |
| editó de 1 a 9 ficheros de código con menos de 5 errores de Bash | opusplan (Opus planifica, Sonnet ejecuta) |
| lo demás | Opus estaba bien |

Las ediciones de documentación (`.md`, `.json`, `.yaml`…) no cuentan como código. El ahorro es una cota alta: los mismos tokens al precio del modelo menor, aunque un modelo menor puede necesitar más turnos.

## Uso del plan (5 horas y semana)

El % del plan solo existe con suscripción (Pro, Max, Team…): con API no hay límites de 5 horas ni semanales y no salen los relojes, solo lo gastado. El % no está en los registros. Claude Code lo recibe de Anthropic y solo se lo pasa a la statusLine y a los plugins. El tokenómetro lo toma de:

1. **El plugin [sub-meter](https://github.com/midudev/better-claude)**, de Miguel Ángel Durán (midudev), si lo tienes: guarda su última lectura en `~/.claude/plugins/store/sub-meter_*.json`.
2. **`tokenometro statusline`**, incluido aquí: lee el JSON que Claude Code manda a la statusLine (`rate_limits`) y lo deja en `~/.local/share/tokenometro/plan.json`. Se activa con `tokenometro install --statusline`, o a mano en `~/.claude/settings.json`: `"statusLine": {"type": "command", "command": "\"$HOME/.local/share/tokenometro/tokenometro\" statusline"}`. Si ya tienes otra statusLine, encadénala:

   ```
   "$HOME/.local/share/tokenometro/tokenometro" statusline --tee | <tu comando actual>
   ```

   En Windows el programa está en `%LOCALAPPDATA%\tokenometro\tokenometro.exe` y `plan.json` va a su lado. El instalador imprime la orden exacta cuando encuentra otra statusLine.

Por sí sola, `tokenometro statusline` muestra `5h 46%  week 20%` y añade `· runs out 16:40` cuando, al ritmo que llevas desde que se abrió la ventana, llegarías al 100 % antes del reinicio (con `TOKENOMETRO_LANG=es` sale en castellano: `semana 20% · se agota jue 16:40`).

Usa la lectura más reciente de las dos. Sin ninguna, el panel enseña solo lo gastado en las últimas 5 horas y 7 días.

**Cuando el plan se agota** no hay que configurar nada: Claude Code deja anotado en la sesión cada mensaje que rechaza por el límite, con la ventana y cuándo se reinicia. El reloj se queda al 100 % hasta entonces, y *Evolución* enseña cada vez que ha pasado. Sin lectura del %, lo que habías gastado las últimas veces que se agotó sale junto a lo que llevas ahora, como referencia.

Con dos suscripciones en el mismo equipo las lecturas no se distinguen: el % que se ve es el de la última refrescada.

**Techo estimado**: cada lectura se guarda junto a lo gastado en esa ventana. El techo es la mediana de *gastado × 100 / %* (lecturas con al menos un 10 %). Es aproximado: el % incluye lo que uses en claude.ai o en otro equipo, y Anthropic no publica cómo pondera cada modelo.

**Codex** no necesita nada: escribe los límites de su plan en sus propias sesiones con cada respuesta y el tokenómetro enseña los últimos, duren lo que duren (5 horas y una semana, o 30 días en el plan gratuito). Lo que uses en otro equipo sale después de tu próximo mensaje en Codex. Con una clave de API no hay límites, solo lo gastado.

## Configuración

Todo vive en `~/.local/share/tokenometro/`. Tras editar algo, reinicia (ver más abajo).

### `clients.json`

Agrupa sesiones por cliente según la carpeta donde trabajaste (gana la primera ruta que coincida). Es opcional y solo lo creas tú: copia `clients.example.json` a `clients.json` y edítalo. Sin él, todas las sesiones cuentan como «otros». El cliente se asigna por sesión y mes: una sesión que pasa por carpetas de dos clientes cuenta entera para uno.

- `clients`: nombre → lista de fragmentos de ruta.
- `cut` (opcional): fecha AAAA-MM-DD del cambio que quieres medir en «Antes / después». Por defecto, hace 7 días.

### `prices.json`

Precio por millón de tokens en dólares (tarifa API oficial) de cada modelo actual y de los anteriores (Fable, Mythos, Opus, Sonnet y Haiku): entrada, salida, lectura de caché y escritura de caché a 5 minutos y a 1 hora. Se busca el nombre dentro del id del modelo y gana el más largo, así que `claude-opus-5` no se confunde con `claude-opus-5-5` y valen los prefijos de Bedrock o Vertex. `_default` se usa con modelos que no estén en la lista. Revísalo cuando Anthropic cambie precios o saque modelos.

`prices.json` es del tokenómetro y se sustituye en cada actualización, para que te lleguen los modelos nuevos y los cambios de precio. Tus precios van en `prices.local.json`, a su lado: gana siempre, campo a campo, así que pon solo lo que cambie:

```json
{"claude-opus-5-5": {"input": 4.5}, "_currency": {"eur_per_usd": 0.95}}
```

Si vienes de Python 0.7 o anterior y habías editado `prices.json`, copia tus cambios a `prices.local.json` antes de instalar: `prices.json` se sustituye.

`_currency` controla los euros:

```json
"_currency": {"default": "USD", "eur_per_usd": 0.91, "date": "2026-11-19"}
```

El tipo de cambio se actualiza a mano, en `prices.local.json`: el tokenómetro no lo descarga.

### Variables de entorno

| Variable | Para qué | Por defecto |
|---|---|---|
| `TOKENOMETRO_PORT` | Puerto del panel | 7878 |
| `TOKENOMETRO_COST_WARN` | Avisa cuando una sesión pasa de este importe (en $) | 50 |
| `TOKENOMETRO_CUT` | Fecha de corte de «Antes / después» | la de `clients.json` o hace 7 días |
| `TOKENOMETRO_CURRENCY` | `EUR` o `USD` por defecto | la de `prices.json` |
| `TOKENOMETRO_LANG` | `en` o `es` por defecto | `en` |
| `TOKENOMETRO_UPDATE_CHECK` | `0` para no preguntar nunca a GitHub por versiones nuevas | `1` |
| `TOKENOMETRO_PRICE_REFRESH` | `0` para no tomar nunca de LiteLLM el precio de un modelo que falte | `1` |
| `TOKENOMETRO_AUTO_APPLY` | `1` para empezar con el piloto automático activo, hasta que se toque su interruptor | `0` |
| `TOKENOMETRO_NO_START` | `1` para que el instalador no lo arranque | |

`install` guarda `TOKENOMETRO_UPDATE_CHECK`, `_PRICE_REFRESH`, `_COST_WARN`, `_LANG` y `_CUT` en `options.json`, en la carpeta de datos, para que sigan valiendo fuera de la sesión que las definió. Esa carpeta debe estar en un disco local: la base de datos no se puede compartir entre equipos. En Linux y macOS define `HTTPS_PROXY` si necesitas proxy.

## Uso por consola

```bash
tokenometro serve      # servidor en primer plano
tokenometro start      # servidor en segundo plano (lo que ejecuta el hook)
tokenometro ingest     # lee lo nuevo y saca un resumen
tokenometro report 2026-11 --by client --cur EUR   # CSV mensual por la salida estándar
tokenometro digest 2026-11-17   # resumen de la semana que contiene ese día
```

`report` admite `[AAAA-MM]` (por defecto el mes actual), `--by session|client`, `--client NOMBRE`, `--cur USD|EUR` y `--json` (las mismas filas en JSON, para scripts). El mismo CSV está en el panel, en *Desglose → Por cliente*. `digest` imprime el resumen en Markdown de una semana (de lunes a domingo; por defecto la pasada), o en JSON con `--json`. El servidor también escribe solo el de la semana pasada, una vez, como `~/.claude/reports/tokenometro-semana-AAAA-Www.md` (`tokenometro-week-…` en inglés).

Reiniciar el servidor (solo lo para si es Tokenometro):

```bash
tokenometro restart
```

## Si algo falla

- **El panel no abre.** Se levanta con cada sesión de Claude Code; para levantarlo a mano: `tokenometro start`. Si sigue sin responder, mira `tracker.log` en la misma carpeta. Si otro programa usa el puerto 7878, define `TOKENOMETRO_PORT` y vuelve a instalar.
- **No salen los relojes del plan («Sin lectura del plan: solo lo gastado»).** Necesitan una lectura del uso del plan: activa `tokenometro statusline` (ver [Uso del plan](#uso-del-plan-5-horas-y-semana)) y manda un mensaje en Claude Code.
- **«N modelo(s) sin precio».** Hay un modelo en tus logs que no está en `prices.json` y se valora a `_default`. Añádelo a `prices.local.json` y reinicia.
- **«N fichero(s) no se pudieron ingerir» / `ingest error:` en `tracker.log`.** La base de datos rechazó un transcript; el panel muestra un aviso rojo con el primer fichero y el error. No se pierde nada: esos ficheros se reintentan en cada refresco y sus datos faltan en el panel hasta que funcione. Lo habitual es un `usage.db` escrito por otra versión de Tokenómetro: actualiza a la última versión o renombra `usage.db` para que se reconstruya desde tus logs. Solo vuelven las sesiones cuyos logs sigan en disco (Claude Code borra los antiguos); el historial de las tarjetas, lo aplicado o descartado y las lecturas del plan se pierden, así que conserva el fichero renombrado.
- **Las cifras no cuadran con mi factura.** Con suscripción pagas el plan, no estos importes; con la API, mira [qué significa «€ eq.»](#qué-significa--eq).
- **He editado `clients.json` o `prices.local.json` y no cambia nada.** Reinicia: `tokenometro restart`.

## Ficheros

| Fichero | Qué es |
|---|---|
| `tokenometro` | El ejecutable: lector, base de datos, reglas, panel, hook y statusLine |
| `prices.json` | Precios por modelo (`prices.local.json` los sobrescribe) |
| `usage.db` | Datos. Si lo borras pierdes lo que ya no esté en los registros y el historial de tarjetas y del plan |
| `plan.json` | Última lectura del plan de `tokenometro statusline` |
| `tracker.log` | Log del servidor |

## Licencia

MIT. Ver [LICENSE](LICENSE). Para colaborar, [CONTRIBUTING.md](CONTRIBUTING.md).
