# Tokenometro: lo que falta para sacar Rust

Estado: Python 0.8.0 (puente) y Rust 0.9.0. Lo de abajo está hecho salvo lo marcado `[ ]`.

## 1. Publicar el puente de Python 0.8.0
Hay que hacerlo primero: los usuarios actuales se enteran del cambio por el aviso de `tracker.py`.
- [ ] Push de `release/python-bridge` (worktree `../tokenometro-bridge`).
- [ ] PR a `develop` y merge (lo hace una persona; Claude no mergea).
- [ ] Crear la release v0.8.0.

## 2. Rama `feature/rust`: quitar el Python
No llevar a `main` hasta publicar el puente (sección 1).
- [x] Borrar `tracker.py`, `install.py`, `start.py`, `statusline.py`, `demo.py`, `cli.py`, `pyproject.toml`, `hooks/`, `.claude-plugin/`, los tests de Python y `rust/compare/compare.py`.
- [x] Icono rescatado en `rust/assets/icon.png`; `prices.json` y `clients.example.json` se quedan en la raíz, donde ya los buscan la CI, la release y los tests.
- [x] Subir `Cargo.toml` y `Cargo.lock` a 0.9.0 (y `config.rs` lee la versión del crate).
- [x] `rust/tests/test_core.rs`: quitar la comparación de versión que lee `pyproject.toml`; el aviso 0.9.0→0.9.1 está probado.
- [x] CI: quitar el job `plugin`; el job `prices` valida el `prices.json` que usa Rust y hay un job `install-smoke` definido para Ubuntu, macOS y Windows (en Linux y macOS sin probar todavía).
- [x] Revisar `CONTRIBUTING` y la detección de `pipx` en `rust/src/install.rs` (eliminada: un ejecutable descargado no vive en `site-packages`).

## 3. Probar lo que no está probado
- [ ] Workflow `release.yml` (nunca ejecutado, sin probar; no darlo por bueno): lanzarlo con una tag de prueba (`v0.9.0-rc.1`) y revisar el borrador, los 5 binarios, `SHA256SUMS`, que Linux es estático y que macOS arm64 arranca. La comprobación de tag ya acepta `v0.9.0-rc.1`.
- [x] `install`, `uninstall`, `start` y `report` de Rust en un HOME limpio en local en Windows con Git Bash.
- [ ] `install-smoke` en Linux y macOS: sin probar; no darlo por bueno (en Windows sí se ejecutó en local con Git Bash).
- [ ] Doble clic al `.exe` en Windows: ahora oculta su consola si es la única del proceso; sin probar en un equipo limpio y sin probar el ocultado real de consola; no darlo por bueno.
- [x] Última pasada de `compare.py` antes de borrarlo: demo 50/50 y edge 53/53.
- [x] Ver cómo se renderizan los README y sus enlaces (enlaces, imágenes y anclas existentes).
- [x] Migración desde Python: `tokenometro install` identifica el servidor Python, lo para, sustituye el hook y reutiliza `usage.db` (probado con Python real y con test Rust).

## 4. Publicar la v0.9.0
- [ ] Tag `v0.9.0`; el workflow crea un BORRADOR.
- [x] Notas de migración en `release.yml` (qué cambia, cómo pasar de Python, datos, desinstalar y SmartScreen/Gatekeeper).
- [ ] Publicar el borrador.

## 5. Decisiones y limpieza
- [ ] Confirmar la numeración. Si Codex sale con otro número, cambiar `RUST_FROM` en `rust/src/data.rs` y en el `tracker.py` del puente (`release/python-bridge`).
- [ ] Quitar el worktree `tokenometro-bridge` cuando se mergee el puente.
- [ ] Borrar `%TEMP%\tokenometro-compare-evlzj7m8`.
- [ ] Actualizar la memoria `rust-migration-plan.md` con la numeración y la rama del puente.
- [ ] Icono del ejecutable, bandeja del sistema y firma (ver `PROMPT-SIGUIENTE.md`, parte 2).
