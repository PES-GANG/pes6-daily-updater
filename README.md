# PES 6 Daily Updater (`PES6DailyEdit`)

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/javierchileno33)

Aplicación de escritorio (y CLI) en **Rust** para mantener actualizado diariamente tu **Option File de Pro Evolution Soccer 6** (`KONAMI-WIN32PES6OPT`) con plantillas, traspasos, datos de jugadores, dorsales, capitanes y formaciones reales del fútbol actual.

Probado con **PES 6 Original**, **PECH 26** y **PES 6 The Den Patch 30**.

---

## 🙏 ¡Un chillón de gracias a @gvoze32!

Este proyecto **no existiría sin el increíble trabajo de [@gvoze32](https://github.com/gvoze32)**, creador original de **[FL Daily Edit](https://github.com/gvoze32/fldailyedit)** para Football Life 2027 / 2026 y PES 2021.

**¡Un chillón de gracias a gvoze32** por diseñar una arquitectura tan limpia en Rust y publicarla bajo licencia **MIT**, permitiendo reutilizar sus módulos de scraping multifuente (`fl-sources`), normalización/fuzzy matching (`fl-text`), utilidades de archivos (`fl-fs`) y la idea completa de actualización diaria automática para traer esta magia también a nuestro querido **PES 6**!

Agradecimientos también a **Compulsion** (*PESFan Editor*) y **PeterC10** (*COFPES-OF-Editor-6* / *PESEditor*) por documentar el formato binario y cifrado de `KONAMI-WIN32PES6OPT`.

---

## ✨ Qué actualiza

- **Selección de equipos por liga:** actualiza todos los clubes o elige equipos puntuales (o ligas completas) agrupados por liga desde la interfaz o con `--clubs`.
- **Traspasos y plantillas:** altas, cesiones, regresos y bajas respetando el límite de 32 jugadores por club de PES 6.
- **Contraste multifuente:** utiliza **FotMob** como fuente principal (con fallback automático SSR `__NEXT_DATA__`) y contrasta/reconcilia traspasos contra **Wikipedia, Transfermarkt, Sortitoutsi, BeSoccer, Sofascore y Soccerway**.
- **Datos de jugadores:** actualiza edad, nacionalidad y posición registrada/jugable.
- **Creación de jugadores faltantes:** cuando un futbolista real del club no existe en el Option File, crea su ficha en un slot libre (sin tocar clubes ni selecciones nacionales) con nombre (≤15 caracteres), nombre de camiseta, datos biométricos y stats realistas escalados al nivel del club y su posición.
- **Dorsales reales** (`1..99`, sin duplicados).
- **Capitanes.**
- **Formaciones reales** (`4-3-3`, `4-2-3-1`, `4-4-2`, `4-1-4-1`, `3-5-2`, `3-4-3`, `5-3-2`, etc.).
- **Once titular y suplentes** optimizados según la formación y valoraciones PES 6.

## 🛡️ Seguridad

- Verifica los 10 checksums de bloques y la integridad estructural del Option File antes y después de escribir.
- Crea un **backup automático** en `%LOCALAPPDATA%\PES6DailyEdit\backups\` antes de modificar tu archivo.
- Incluye modo **Vista previa (sin guardar)** y reporte detallado en `%LOCALAPPDATA%\PES6DailyEdit\reports\`.

## 🚀 Cómo usar

1. **Cierra PES 6.**
2. Abre `PES6DailyEdit.exe` (descárgalo desde la sección [Releases](https://github.com/javierchileno33/pes6-daily-updater/releases)).
3. El programa autodetecta tu `KONAMI-WIN32PES6OPT` (incluyendo carpetas de parches como `PECH26` o `PES 6 The Den Patch 30`). También puedes elegirlo manualmente con **Examinar...**.
4. Haz clic en **Vista previa (sin guardar)** para revisar los cambios o directamente en **Actualizar Option File**.

### Uso desde línea de comandos (CLI)

```powershell
# Inspeccionar un Option File (clubes, jugadores, slots libres)
PES6DailyEdit.exe inspect --save "C:\ruta\a\KONAMI-WIN32PES6OPT"

# Vista previa sin modificar el archivo
PES6DailyEdit.exe run --save "C:\ruta\a\KONAMI-WIN32PES6OPT" --preview

# Actualizar solo equipos puntuales
PES6DailyEdit.exe run --save "C:\ruta\a\KONAMI-WIN32PES6OPT" --clubs "Colo-Colo,Real Madrid" --preview

# Actualizar el Option File (solo FotMob sin contraste multifuente: agregar --no-cross-check)
PES6DailyEdit.exe run --save "C:\ruta\a\KONAMI-WIN32PES6OPT"
```

## 🛠️ Compilación desde código fuente

```powershell
cargo build --release -p pes6-app
cargo test -p pes6-save
```

El ejecutable final se genera en `target\release\PES6DailyEdit.exe`.

---

## ☕ Apoyar el proyecto

Si esta herramienta te ahorra horas actualizando tus Option Files de PES 6 y quieres invitarme un café:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/javierchileno33)

---

## 📄 Licencia

Distribuido bajo licencia **MIT** ([LICENSE](LICENSE)). Los componentes de terceros conservan sus licencias y atribuciones originales en [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
