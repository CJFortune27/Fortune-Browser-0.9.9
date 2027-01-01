# Fortune Browser 1.0.0 Preview

<sub>Compilación de preparación — no es todavía el lanzamiento estable 1.0.0.</sub>

Esta rama reúne mejoras de estabilidad, descargas, navegación y mantenimiento antes de cerrar la versión 1.0.0. La versión estable 0.9.9 sigue siendo independiente.

## Novedades de esta Preview

- Restauración diferida de sesiones y manejo de fallos de procesos WebView2.
- Sugerencias de la barra de direcciones a partir del historial y los marcadores.
- Iconos reales de sitios (favicons) en las pestañas mediante la API de WebView2.
- Descargas con pausa, reanudación, cancelación, recuperación, velocidad y ETA.
- Diálogo nativo de Windows «Guardar como» para elegir el destino de cada descarga.
- Controles de protección, limpieza selectiva de datos, historial y marcadores.
- Validación automatizada con Rustfmt, pruebas Rust y Clippy con advertencias tratadas como errores.
- Licencia Apache 2.0 para el código original y avisos para componentes de terceros.

## Descargar la compilación Preview

El workflow de GitHub Actions genera un artefacto con este nombre:

`FortuneBrowser-1.0.0-Preview-Windows-x64`

En GitHub, abre **Actions → Build Fortune Browser for Windows**, entra en la ejecución aprobada y descarga ese artefacto. El ZIP se llama:

`FortuneBrowser-1.0.0-Preview-Windows-x64.zip`

No se reemplaza ni se publica sobre la descarga estable `0.9.9`. El artefacto solo aparecerá cuando termine correctamente el workflow de esta rama.

## Ejecutar

1. Extrae el ZIP completo en una carpeta.
2. Mantén juntos `FortuneBrowser.exe`, `WebView2Loader.dll`, `extensions`, `wa`, `lists` y los archivos de avisos/licencias.
3. Ejecuta `FortuneBrowser.exe`.

Se necesita Windows x64 y un WebView2 Runtime compatible con extensiones (120.0.2210.55 o posterior). No elimines `WebView2Loader.dll` ni las carpetas del paquete.

## Compilar desde el código

En Windows x64, instala Node.js 22, Git, Corepack/pnpm y Rust con la toolchain MSVC. Después ejecuta `build-release.bat`. El ZIP local se crea en:

`dist/FortuneBrowser-1.0.0-Preview-Windows-x64.zip`

GitHub Actions ejecuta también las pruebas de JavaScript y Rust, Clippy, la compilación Release x64 y el empaquetado portable.

## Alcance y pendientes

Esta compilación sigue siendo Preview. Antes de declarar estable la 1.0.0 quedan pendientes el aislamiento real del modo privado, el instalador definitivo, la firma Authenticode cuando exista un certificado de publicación y las pruebas manuales de interfaz, ventanas, monitores y escalado DPI en Windows.

Los perfiles locales visuales actuales no son perfiles privados ni aíslan cookies o almacenamiento.

## Licencias

El código original de Fortune Browser se distribuye bajo Apache License 2.0. Las extensiones, bibliotecas, listas y recursos de terceros conservan sus licencias propias; consulta `THIRD-PARTY-NOTICES.txt` y `LICENSES/`.

Los módulos de WhatsApp y multimedia se conservan sin cambios en esta preparación.
