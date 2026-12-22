# ¿Rust, pero se abre en el navegador? Qué es y qué opciones hay

## Por qué se ve así
Tokenometro es un servidor local pequeño que lee los logs de Claude Code y sirve el dashboard en `http://127.0.0.1:7878`. Al hacer doble clic sale una consola porque el `.exe` es un programa de consola. Lo del navegador no es raro: Jupyter, Syncthing o Grafana funcionan igual. Lo raro era la ventana negra abierta, y eso ya está corregido.

## Cambio ya hecho
El doble clic instala, abre el navegador y cierra la consola sola. Solo se queda abierta si hay un error.

## El problema que viste en la captura
"Port 7878 is used by another program": el servidor de Python seguía en marcha, así que el navegador mostrará el dashboard de Python, no el de Rust. Para probar Rust de verdad hay que parar antes el de Python (o usar `--port`).

## Opciones para que parezca una app
| Opción | Qué da | Coste |
|---|---|---|
| A. Dejarlo así + icono | Doble clic abre el navegador, sin consola. Mismo ejecutable único. | Muy bajo |
| B. Icono en la bandeja (tray) | Icono junto al reloj con "Abrir dashboard / Salir". Se siente app. | Dependencia nueva (`tray-icon`), más código por plataforma |
| C. Ventana propia (webview) | Ventana sin navegador, como una app nativa. | Dependencia grande (`wry`/WebView2 en Windows, WebKit en Linux), el binario crece y complica las 5 plataformas |

Recomendación: A ahora (con icono) y valorar B más adelante si se quiere. C rompe la idea de "un ejecutable sin dependencias".

## Icono
- Windows no lo toma del PNG: hay que incrustar un `.ico` en el `.exe` al compilar. Eso necesita una dependencia de build (`winres` o `embed-resource`) y tu permiso.
- No encuentro en el repo ninguna imagen de LinkedIn. El único logo es `.claude-plugin/icon.png` (512x512), que se borra al quitar el plugin. Hay que decidir cuál usar y moverla a `rust/assets/` antes de borrar nada.

## Decisiones tuyas
- [ ] ¿Opción A, B o C?
- [ ] ¿Permiso para añadir la dependencia de build del icono?
- [ ] ¿Qué imagen es la de LinkedIn? Pásame el fichero o la ruta.
