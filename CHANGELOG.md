# Fortune Browser — registro de cambios

## 1.0.0 Preview (en preparación)

Esta compilación es una vista previa técnica. No representa todavía el lanzamiento definitivo de 1.0.0.

### Incluido en la rama de preparación
- Manejo de fallos de procesos WebView2 y restauración diferida de sesiones.
- Mejoras de navegación, pestañas, búsqueda en página y persistencia de ajustes.
- Descargas con pausa, reanudación, cancelación, recuperación, estimación de tiempo restante y selector nativo de ubicación por descarga (Guardar como).
- Limpieza selectiva de datos, gestión de historial y marcadores.
- Sugerencias de la barra de direcciones basadas en historial y marcadores.
- Favicons reales por pestaña, obtenidos desde la API nativa de WebView2.
- Gestor de descargas con búsqueda, filtros por estado, tarjetas de progreso y acciones rápidas; el desplegable compacto usa controles en línea.
- Extracción del almacenamiento y estado de descargas a `downloads.rs`, reduciendo responsabilidades de `main.rs` sin cambiar el flujo COM de WebView2.
- Extracción de preferencias, temas, fondos de pantalla y perfiles locales a `profiles.rs`, manteniendo la migración del perfil antiguo y la persistencia de ajustes.
- Ventanas emergentes con límites más compactos, respetando mejor el tamaño solicitado por la página y el espacio disponible del monitor.
- Instalador Inno Setup por usuario, con AppId estable para futuras actualizaciones y sin borrar el perfil de datos al instalar o desinstalar.
- Modo privado con perfil WebView2 temporal independiente, datos de sesión no persistentes, historial separado y limpieza al cerrar la última pestaña y terminar descargas activas.
- Reglas de protección y actualización validada de listas con posibilidad de rollback.
- Licencia Apache 2.0 para el código original y avisos de licencias de terceros.
- Validación automatizada de formato, pruebas y Clippy con advertencias tratadas como errores.

### Aún pendiente antes de la versión final
- Pruebas interactivas de WebView2 en equipos Windows reales: ventanas, monitores, escalado DPI, perfiles privados y descargas.
- Firma Authenticode con un certificado real de publicación.
- Modularización de `main.rs` y revisión final de versión/documentación.

Los cambios de esta vista previa no modifican los módulos de WhatsApp ni multimedia.
