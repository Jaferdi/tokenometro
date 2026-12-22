# Prompt: cerrar la migración a Rust de Tokenometro (fase 8 y siguientes)

Copia desde aquí hasta el final y pásaselo a la IA.

---

## Contexto

Trabajas en Tokenometro, en la rama `feature/rust` (base `develop`). Tokenometro lee los logs de Claude Code y Codex, guarda el uso en SQLite y sirve un dashboard local en `http://127.0.0.1:7878`. El original es Python (`tracker.py` y compañía) y ya está portado a Rust en `rust/`. El plan y su estado están en `rust/MIGRACION.md`, y la lista de pendientes en `rust/PENDIENTE.md`. Léelos antes de empezar.

Decisiones ya tomadas (no las reabras):
- La distribución final es solo Rust: un ejecutable por plataforma en la GitHub Release y `tokenometro install`, que registra el hook `SessionStart` y, opcionalmente, el `statusLine` en `settings.json`.
- No habrá Python, ni pipx, ni plugin, ni marketplace, ni descarga desde el hook, ni fallback a Python.
- Hay 5 plataformas: Windows x64, macOS x64 y arm64, y Linux x64 y arm64 (musl con cargo-zigbuild). El workflow es `.github/workflows/release.yml`.
- La numeración es Python 0.8.0 como última versión puente y Rust desde 0.9.0. `RUST_FROM = "0.9.0"` está en `tracker.py` y en `rust/src/data.rs`.
- El puente Python 0.8.0 está en la rama `release/python-bridge` (worktree `../tokenometro-bridge`), commiteado y sin push. Se publica antes que todo lo de este prompt.
- En Windows, el doble clic al `.exe` sin argumentos ejecuta `install`, abre el navegador y cierra la consola, salvo si hay error. Está en `rust/src/main.rs`, sin commitear y sin probar en un equipo limpio.

## Reglas de trabajo

- Responde en español. Haz cambios mínimos y coherentes con el estilo del fichero.
- Nada de comentarios que expliquen qué hace el código; solo el porqué cuando no sea obvio.
- Para cada bug, primero un test que falle y después el arreglo.
- No añadas dependencias sin justificarlas y pedir permiso. Varias tareas de abajo las necesitan: para y pregunta.
- No hagas commit ni push sin que se pida. Nunca pongas `Co-Authored-By` ni ninguna atribución.
- No toques `.env`, claves ni credenciales. No escribas tokens en ficheros ni comandos.
- No pares procesos que no hayas lanzado tú. En la máquina del usuario puede estar corriendo el servidor Python (`pythonw ...tracker.py serve`) en el puerto 7878.
- Una tarea no está terminada sin que pasen `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` y `cargo test` dentro de `rust/`. Di qué se probó de verdad y qué no.

## Parte 1. Imprescindible para sacar la 0.9.0

### 1.1 Quitar el Python
Solo cuando el usuario confirme que el puente 0.8.0 está publicado.
- Borra `tracker.py`, `install.py`, `start.py`, `statusline.py`, `demo.py`, `cli.py`, `pyproject.toml`, `hooks/`, `.claude-plugin/` y los tests de Python (`tests/`).
- Borra `rust/compare/compare.py` cuando esté repasado (ver 1.4).
- Antes, rescata a `rust/assets/` lo que Rust siga usando, como `prices.json`, los ejemplos de `clients` y el icono, y ajusta las rutas en `build.rs`, `include_*` y `install.rs`.
- Busca referencias colgantes: `grep -rn "tracker.py\|pyproject\|pipx\|start.py\|statusline.py\|\.claude-plugin"` fuera de `target/`.

### 1.2 Versión 0.9.0
- Sube `rust/Cargo.toml` y `Cargo.lock` a `0.9.0`.
- En `rust/tests/test_core.rs` (sobre la línea 170) hay un test que compara la versión con `pyproject.toml`. Cámbialo para que compare con la tag o elimínalo con un motivo.
- El aviso de actualización de Rust debe seguir funcionando sobre las releases de Rust: la 0.9.1 avisa a la 0.9.0.

### 1.3 CI
- Elimina el job `plugin`, que comprueba que `hooks.json` contiene `start.py`.
- Revisa el job `prices`: ahora debe validar el `prices.json` que usa Rust.
- Añade un job de smoke de instalación en Windows, macOS y Linux:
  - `HOME`/`USERPROFILE` y `CLAUDE_CONFIG_DIR` en un directorio temporal.
  - `tokenometro install` comprueba que `settings.json` tiene el hook una sola vez.
  - Un segundo `install` no duplica el hook.
  - `tokenometro start` levanta el servidor, `/api/data` responde 200 y `report` sale sin error.
  - `tokenometro uninstall` deja `settings.json` sin nuestras entradas y conserva las ajenas.
  - Pon un `settings.json` previo con un `statusLine` ajeno y otro hook ajeno, y comprueba que no se tocan.
- Revisa la detección de `pipx` en `rust/src/install.rs` (sobre la línea 278). Ya no aplica en una instalación nueva, pero sí para migrar desde Python: decide y justifica.

### 1.4 Paridad final con Python
Antes de borrar `compare.py`, ejecútalo en segundo plano con la salida a un fichero, en 3 zonas horarias, y comprueba que siguen saliendo 131 OK. Si algo sale mal, arréglalo con un test antes de seguir.

### 1.5 Release
- Prueba `release.yml` con una tag de prueba (`v0.9.0-rc.1`) en un fork o rama, sin publicar. Comprueba:
  - Los 5 binarios, `SHA256SUMS` y que la release se crea como borrador.
  - Que el binario de Linux es estático (`file`, `ldd`).
  - Que el de macOS arranca en arm64.
- Sustituye las notas genéricas por notas de migración:
  - Qué cambia.
  - Cómo pasar de Python: descargar y ejecutar `tokenometro install`, que reemplaza el hook de Python sin duplicarlo.
  - Dónde quedan los datos.
  - Cómo desinstalar.
  - Avisos de SmartScreen y Gatekeeper (ver 2.4).

### 1.6 Migración desde Python en una máquina real
Caso: un usuario con Python instalado (hook de `start.py` y servidor Python en el puerto 7878) ejecuta `tokenometro install`. Ahora sale "Port 7878 is used by another program; it was left running", y el navegador muestra el dashboard de Python.
- Si quien escucha en el puerto es nuestro servidor Python (compruébalo, por ejemplo, con la respuesta de `/api/data` o una cabecera que lo identifique), para el Python y arranca el de Rust.
- Si es un programa ajeno, deja el comportamiento actual.
- Comprueba que se reutiliza el `usage.db` del Python o que se reingesta sin duplicar. Documenta cuál de los dos ocurre.
- Hazlo con un test.

### 1.7 README y docs
- Revisa los enlaces y la sección de instalación en `README.md` y `README.es.md`.
- Revisa `CONTRIBUTING` para que solo hable de cargo.
- Quita `PENDIENTE.md`, `ABRIR-COMO-APP.md` y este fichero cuando ya no hagan falta.

## Parte 2. Que parezca una aplicación (pregunta antes de cada dependencia)

### 2.1 Icono del ejecutable
- Incrusta un `.ico` en el `.exe` de Windows con `winres` o `embed-resource` (dependencia de build; pide permiso).
- El usuario tiene una imagen de LinkedIn que quiere usar. Pídesela y no inventes una.
- Genera el `.ico` con varios tamaños (16, 32, 48 y 256).
- Usa la misma imagen como favicon del dashboard si aún no lo es.

### 2.2 Sin consola en Windows al hacer doble clic
- Ahora la consola se abre y se cierra sola. Valora si, lanzado sin argumentos desde el Explorador, el programa puede ocultarse con `FreeConsole` o comprobar si el proceso padre es `explorer.exe`, sin romper el uso desde la terminal.
- No cambies `windows_subsystem` a `windows`: rompería `report`, `digest` y `statusline`.

### 2.3 Icono en la bandeja del sistema (opcional, decide el usuario)
- Añade un icono junto al reloj con "Abrir dashboard", "Reiniciar" y "Salir", y el gasto de hoy en el tooltip.
- Requiere `tray-icon` (y en Linux, GTK).
- Valora si va detrás de una feature de cargo para que Linux sin escritorio siga siendo un binario simple.
- Una ventana propia con webview (`wry`) queda descartada salvo que el usuario la pida, porque rompe lo de un ejecutable sin dependencias.

### 2.4 Confianza del sistema operativo
- Windows SmartScreen avisará de "editor desconocido" en un `.exe` sin firmar. macOS Gatekeeper bloqueará el binario descargado con un navegador.
- Documenta los pasos para el usuario: "Más información > Ejecutar de todos modos" y `xattr -d com.apple.quarantine`.
- Plantea al usuario si quiere firmar. Es de pago y necesita certificados, que no se escriben en el repo, solo en los secrets de GitHub.

## Parte 3. Más cosas que se pueden meter (proponer, no implementar sin OK)

Ordénalas por valor para el usuario y estima cada una antes de empezar:

1. **`tokenometro update`**: descarga la última release de su plataforma, verifica el `SHA256SUMS` y se reemplaza a sí mismo. Solo cuando el usuario lo ejecuta, nunca desde el hook. En Windows hay que renombrar el `.exe` en uso.
2. **Gestores de paquetes**: un manifiesto de `winget`, un bucket de `scoop` y un tap de Homebrew, generados por el workflow de release.
3. **`tokenometro doctor`**: comprueba el hook, el `statusLine`, el puerto, la versión, la ruta de datos, si hay un Python antiguo y los permisos, y dice qué arreglar.
4. **Arranque con el sistema** (opcional): que el dashboard esté vivo aunque no se haya abierto Claude Code, con el registro `Run` en Windows, LaunchAgent en macOS y un servicio de usuario systemd en Linux. Se desinstala con `uninstall`.
5. **Exportar e importar los datos** (`usage.db` y la configuración) para cambiar de máquina.
6. **Alertas de presupuesto**: un límite diario o mensual que se vea en el `statusLine` y en el dashboard al acercarse.
7. **Paridad Claude y Codex**: cada agente debe tener las mismas tarjetas y filtros en el dashboard. Revisa que Codex no quede atrás.

## Entrega

Al acabar cada parte:
- Una lista de ficheros cambiados.
- Las verificaciones ejecutadas y su resultado real.
- Lo que quedó sin probar.
- Las decisiones que necesitan al usuario, en una sola tanda de como mucho 5 preguntas.

Sin commits hasta que se pida.
