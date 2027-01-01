# Fortune Browser 0.9.9 — Proton VPN integrado y gestión de pestañas

El código original de Fortune Browser se distribuye bajo Apache License 2.0 (consulta `LICENSE`). Las extensiones, listas y otros recursos de terceros conservan sus licencias propias, detalladas en `THIRD-PARTY-NOTICES.txt`.

La versión 0.9.9 parte de la integración Proton VPN ya funcional de la 0.9.8. Mantiene el perfil WebView2 compartido, el bloqueador, la interfaz y los módulos existentes; no cambia el motor de red de WhatsApp Rust.

## Proton VPN desplegable

- La extensión oficial Proton VPN para Chromium se compila desde el commit fijado `f0399240263d523b9829b153332a92422b6869c8` y se instala desde `extensions/proton`.
- El botón VPN abre la página oficial `popup.html` de la extensión en una vista WebView2 superpuesta dentro de la ventana principal, alineada bajo el botón.
- El desplegable usa el mismo entorno/perfil WebView2 que Fortune, por lo que conserva la sesión y el estado de Proton.
- Se cierra al perder el foco o al pulsar Escape. No se crea una pestaña independiente ni una ventana titulada «Chrome Extension».
- WebView2 no ofrece un botón de acción nativo ni el sistema de popups de la barra de herramientas de Chrome; Fortune aloja la página oficial de la extensión en su propia superficie flotante para obtener el comportamiento visual integrado.
- Se requiere un WebView2 Runtime compatible con extensiones (120.0.2210.55 o posterior).

La protección VPN actúa sobre el tráfico web gestionado por WebView2. Las conexiones de módulos externos no pasan por la extensión.

## Gestión y animación de pestañas

- Arrastre con puntero para cambiar el orden manualmente, con línea de inserción visible.
- Animación FLIP al reordenar, animación de entrada y salida al crear/cerrar pestañas.
- Desplazamiento horizontal cuando hay más pestañas de las que caben en la barra, con auto-desplazamiento durante el arrastre cerca de los bordes.
- Respeta la preferencia del sistema para reducir movimiento.
- La lógica Rust de reordenamiento conserva la pestaña activa y el contenido de cada pestaña.

## WhatsApp Rust

No se modificaron `codigo/src/wa.rs`, `codigo/src/media.rs`, el contenido de `wa/`, ni los archivos fuente y bundle de `codigo/web` como parte de esta actualización. La sesión y persistencia siguen en el perfil habitual de Fortune. El tráfico externo originado por el módulo Rust continúa fuera del túnel de Proton.

## Compilación

En Windows x64, ejecuta `build-release.bat` con Node.js 22, Git, Corepack/pnpm y Rust/MSVC. También se puede compilar desde GitHub Actions; el artefacto se publica como `FortuneBrowser-0.9.9-Windows-x64`.

El workflow compila la extensión oficial, construye y prueba el bundle de WhatsApp, ejecuta las pruebas Rust y genera el paquete portable con `FortuneBrowser.exe`, `WebView2Loader.dll`, `extensions/proton`, `wa` y `lists`.
