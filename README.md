# Inventario de equipos de cómputo

Un **agente** escrito en Rust se ejecuta en cada equipo y recolecta:
- marca, modelo y serial (en Linux solo como root; en macOS no),
- sistema operativo,
- CPU,
- RAM,
- discos,
- temperatura,
- programas instalados.

El agente envía estos datos a un **servidor central**. El servidor también está escrito en Rust, guarda la información en SQLite y sirve un panel web con:

- **Usuarios** con contraseña y dos roles: *administrador/técnico* (todo) y *usuario* (ve sus equipos y abre tickets).
- **Inventario de cualquier equipo**, también los que el agente no escanea: monitores, mouse, teclados, auriculares, impresoras, escáneres, routers, switches, RouterBoard, UPS, etc. Los computadores que reporta el agente aparecen solos como tipo *Computador*; edítalos para poner tipo (torre, portátil, servidor…), código, serial y responsable.
- **Asignación** de equipos a usuarios, con área y ubicación.
- **Hoja de vida** por equipo: alta, cambios de responsable/estado/ubicación, mantenimientos, reparaciones y tickets, con fecha y autor. Se puede imprimir.
- **Tickets** por equipo, con prioridad, técnico y solución.
- **Alertas de seguridad** (solo Windows): equipos sin antivirus activo, con la protección contra alteraciones o el acceso controlado a carpetas apagados, con usuarios administradores, o sin actualizaciones en más de 45 días. Son avisos: el agente **no bloquea** nada (para bloquear, usa las protecciones de Windows/Defender).
- **Programas nuevos:** cada reporte se compara con el anterior y los programas que aparecen quedan en la hoja de vida y en el tablero (últimos 30 días).
- **Tablero** con gráficos (por tipo, estado, área, ubicación, tickets), garantías por vencer, equipos sin reportar, y exportación a CSV.
- **Lista de equipos** con campos a elección: el botón *Campos* agrega o quita columnas. La selección se guarda en cada navegador.

```
[agente en cada PC] --HTTP(S) + token--> [inventario-server] --> inventario.db (SQLite)
                                                 |
                                        panel web en  /
```

| Componente | Archivo | Qué hace |
|---|---|---|
| Agente | `agent/` → `inventario-agent(.exe)` | Escanea el equipo una vez, envía el reporte y termina |
| Servidor | `server/` → `inventario-server(.exe)` | API, base de datos y panel web. Es un solo binario |
| Panel | `server/index.html` | Va incluido dentro del binario del servidor; no se despliega aparte |

Del agente se guarda **el último reporte de cada equipo**, identificado por su nombre de equipo (sin distinguir mayúsculas). El historial de la hoja de vida lo forman los cambios hechos en el panel, no los reportes.

---

## 1. Requisitos

- Rust 1.80 o superior, instalado con [rustup](https://rustup.rs).
- Un compilador de C. Lo necesita SQLite, que se compila junto con el servidor.
  - **Windows:** "Build Tools for Visual Studio" con la carga de trabajo *C++*.
  - **Linux:** `sudo apt install build-essential` en Debian/Ubuntu, o `sudo dnf groupinstall "Development Tools"` en RHEL/Fedora.
  - **macOS:** `xcode-select --install`.

## 2. Compilar

```bash
cargo test --release      # pruebas
cargo build --release     # binarios en target/release/
```

Compila cada binario en el mismo sistema operativo donde va a correr:
- el agente de Windows, en Windows;
- el servidor y el agente de Linux, en Linux;
- el agente de macOS, en un Mac de la misma arquitectura (Apple Silicon o Intel) que los equipos donde va a correr.

También se puede hacer compilación cruzada, pero no está documentada aquí.

## 3. Configuración

Todo se configura con variables de entorno.

| Variable | Dónde | Obligatoria | Descripción |
|---|---|---|---|
| `INVENTARIO_TOKEN` | servidor y agentes | sí | Secreto compartido que los agentes envían al reportar. El panel **no** lo usa |
| `ADMIN_PASSWORD` | servidor | solo el primer arranque | Contraseña (mínimo 8 caracteres) del usuario `admin`, que se crea si no hay ningún administrador activo. Después puedes quitarla |
| `BIND` | servidor | no | Dirección y puerto donde escucha el servidor. Por defecto `0.0.0.0:8080` |

Genera un token largo y aleatorio:

```bash
openssl rand -hex 32
# o en PowerShell:
[Convert]::ToHexString([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
```

> El servidor crea `inventario.db` en su **directorio de trabajo**. Fija siempre ese directorio (en los ejemplos de abajo ya está fijado).

---

## 4. Desplegar el servidor (Linux con systemd, recomendado)

```bash
# 1. Crear un usuario de servicio y el directorio de datos
sudo useradd --system --home /var/lib/inventario --create-home inventario
sudo install -m 755 target/release/inventario-server /usr/local/bin/

# 2. Guardar el token en un archivo que solo pueda leer root
echo "INVENTARIO_TOKEN=PEGA_AQUI_EL_TOKEN" | sudo tee /etc/inventario.env
echo "BIND=127.0.0.1:8080" | sudo tee -a /etc/inventario.env
echo "ADMIN_PASSWORD=UNA_CONTRASEÑA_LARGA" | sudo tee -a /etc/inventario.env   # solo para el primer arranque
sudo chmod 600 /etc/inventario.env
```

En `BIND`, usa `127.0.0.1:8080` si vas a poner HTTPS delante (sección 5). Si no vas a usar HTTPS, usa `0.0.0.0:8080`.

`/etc/systemd/system/inventario.service`:

```ini
[Unit]
Description=Servidor de inventario de equipos
After=network.target

[Service]
User=inventario
WorkingDirectory=/var/lib/inventario
EnvironmentFile=/etc/inventario.env
ExecStart=/usr/local/bin/inventario-server
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/inventario

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now inventario
sudo systemctl status inventario       # debe mostrar "escuchando en http://..."
```

### Alternativa: Docker

No hay que compilar nada: cada push a `main` publica la imagen `ghcr.io/eguee23/jhgpl-server:latest`. En el servidor solo hacen falta Docker con Compose y el archivo `docker-compose.yml`:

```bash
sudo mkdir -p /opt/inventario && sudo chown "$USER" /opt/inventario && cd /opt/inventario
curl -fLO https://raw.githubusercontent.com/eguee23/JHGPL/main/docker-compose.yml

# Token y contraseña inicial (las comillas simples evitan que Compose interprete el signo $)
cat > .env <<'EOF'
INVENTARIO_TOKEN='PEGA_AQUI_EL_TOKEN'
ADMIN_PASSWORD='UNA_CONTRASEÑA_LARGA'
EOF
chmod 600 .env

docker compose up -d
docker compose logs server       # debe mostrar "escuchando en http://..."
```

El panel queda en `http://IP:8080`. La base de datos vive en el volumen `data`, fuera del contenedor. **No uses `docker compose down -v`: borra ese volumen con todo el inventario.**

Si vas a poner HTTPS delante (sección 5), cambia el puerto en `docker-compose.yml` a `"127.0.0.1:8080:8080"`. Docker abre los puertos sin pasar por `ufw`.

### Alternativa: servidor en Windows

El binario no es un servicio de Windows. Para que arranque con el equipo, regístralo como tarea de inicio:

```powershell
New-Item -ItemType Directory -Force C:\Inventario
Copy-Item target\release\inventario-server.exe C:\Inventario\
# El script fija el token y el directorio de trabajo (ahí se crea inventario.db)
@'
@echo off
cd /d C:\Inventario
set INVENTARIO_TOKEN=PEGA_AQUI_EL_TOKEN
set BIND=0.0.0.0:8080
set ADMIN_PASSWORD=UNA_CONTRASEÑA_LARGA
inventario-server.exe
'@ | Out-File -Encoding ascii C:\Inventario\servidor.cmd
icacls C:\Inventario /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administradores:(OI)(CI)F"
schtasks /create /tn "Inventario Servidor" /tr "C:\Inventario\servidor.cmd" /sc onstart /ru SYSTEM /rl highest /f
schtasks /run /tn "Inventario Servidor"
New-NetFirewallRule -DisplayName "Inventario 8080" -Direction Inbound -Protocol TCP -LocalPort 8080 -Action Allow
```

`icacls` deja la carpeta legible solo para SYSTEM y los administradores, porque el `.cmd` contiene el token. Si tu Windows está en inglés, cambia `Administradores` por `Administrators`.

## 5. HTTPS (obligatorio si el tráfico sale de la LAN)

El servidor solo habla HTTP. Para tener HTTPS, pon [Caddy](https://caddyserver.com) delante: obtiene y renueva el certificado solo.

`/etc/caddy/Caddyfile`:

```
inventario.tuempresa.com {
    reverse_proxy 127.0.0.1:8080
}
```

```bash
sudo systemctl reload caddy
```

Después, configura los agentes con `https://inventario.tuempresa.com` en lugar de `http://IP:8080`.

> **El certificado debe ser público** (Let's Encrypt, que Caddy usa por defecto, o el de un proveedor comercial). El agente valida contra las autoridades públicas y **no** confía en certificados autofirmados ni en la CA interna de la empresa. Si el dominio no tiene DNS público, usa el desafío DNS de Caddy (requiere un plugin de tu proveedor de DNS) o quédate con HTTP dentro de la LAN.

## 6. Desplegar el agente

El agente se ejecuta una vez y termina. Puedes correrlo a mano, sin instalar nada, o programarlo para que corra periódicamente.

### Una sola vez, sin instalar

Útil para hacer el inventario inicial, revisar un equipo prestado o probar. Se corre el ejecutable directamente desde una carpeta compartida o una USB. No se copia nada al equipo ni se crea ninguna tarea programada. El equipo queda registrado en el panel con los datos de ese momento; después solo se actualiza si vuelves a correr el agente.

El token se pide por teclado para que no quede guardado en el historial de la consola.

**Windows** (PowerShell; ábrelo **como administrador** si quieres la temperatura, que es lo único que lo exige):

```powershell
$env:INVENTARIO_TOKEN = Read-Host "Token"
\\servidor\share\inventario-agent.exe https://inventario.tuempresa.com
```

Desde `cmd`:

```bat
set /p INVENTARIO_TOKEN=Token: 
\\servidor\share\inventario-agent.exe https://inventario.tuempresa.com
```

**Linux** (con `sudo`, para que pueda leer el serial):

```bash
read -rsp "Token: " T; echo
sudo INVENTARIO_TOKEN="$T" /media/usb/inventario-agent https://inventario.tuempresa.com
```

Si el archivo no se ejecuta, dale permiso con `chmod +x inventario-agent`, o cópialo primero a `/tmp`, porque algunas USB se montan con `noexec`.

**macOS** (no necesita `sudo`):

```bash
xattr -d com.apple.quarantine /Volumes/USB/inventario-agent   # quita el bloqueo de Gatekeeper si vino de USB o descarga
read -rsp "Token: " T; echo
INVENTARIO_TOKEN="$T" /Volumes/USB/inventario-agent https://inventario.tuempresa.com
```

Al terminar debe mostrar `inventario enviado`. Cierra la consola: el token solo vivía en esa sesión.

### Windows (Programador de tareas, como SYSTEM)

La temperatura se lee por WMI, y WMI **exige privilegios de administrador**. Por eso la tarea se ejecuta como `SYSTEM`.

Ejecuta esto en PowerShell **como administrador** en cada equipo, o despliégalo por GPO, Intune o PDQ:

```powershell
New-Item -ItemType Directory -Force C:\ProgramData\Inventario
Copy-Item \\servidor\share\inventario-agent.exe C:\ProgramData\Inventario\
@'
@echo off
set INVENTARIO_TOKEN=PEGA_AQUI_EL_TOKEN
"C:\ProgramData\Inventario\inventario-agent.exe" https://inventario.tuempresa.com
'@ | Out-File -Encoding ascii C:\ProgramData\Inventario\agente.cmd
icacls C:\ProgramData\Inventario /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administradores:(OI)(CI)F"
# Diario a las 10:00, y también al arrancar el equipo
schtasks /create /tn "Inventario Agente" /tr "C:\ProgramData\Inventario\agente.cmd" /sc daily /st 10:00 /ru SYSTEM /rl highest /f
schtasks /create /tn "Inventario Agente (inicio)" /tr "C:\ProgramData\Inventario\agente.cmd" /sc onstart /delay 0005:00 /ru SYSTEM /rl highest /f
schtasks /run /tn "Inventario Agente"     # primer reporte inmediato
```

### Linux (cron como root)

```bash
sudo install -m 755 inventario-agent /usr/local/bin/
echo 'INVENTARIO_TOKEN=PEGA_AQUI_EL_TOKEN' | sudo tee /etc/inventario-agent.env
sudo chmod 600 /etc/inventario-agent.env
echo '0 10 * * * root . /etc/inventario-agent.env && INVENTARIO_TOKEN=$INVENTARIO_TOKEN /usr/local/bin/inventario-agent https://inventario.tuempresa.com >/dev/null' \
  | sudo tee /etc/cron.d/inventario
```

En Linux, la lista de programas se obtiene de `dpkg` (Debian/Ubuntu) o de `rpm` (RHEL/Fedora).

### macOS (cron como root)

```bash
sudo install -m 755 inventario-agent /usr/local/bin/
echo 'INVENTARIO_TOKEN=PEGA_AQUI_EL_TOKEN' | sudo tee /etc/inventario-agent.env
sudo chmod 600 /etc/inventario-agent.env
(sudo crontab -l 2>/dev/null; echo '0 10 * * * . /etc/inventario-agent.env && INVENTARIO_TOKEN=$INVENTARIO_TOKEN /usr/local/bin/inventario-agent https://inventario.tuempresa.com >/dev/null') | sudo crontab -
```

En macOS el agente reporta sistema operativo, CPU, RAM y discos, pero **no** marca, modelo, serial, programas instalados ni alertas de seguridad.

### Verificar

Al terminar, el agente imprime `inventario enviado`, o muestra el error y termina con código 1. Abre `https://inventario.tuempresa.com`, entra con `admin` y la contraseña de `ADMIN_PASSWORD`, y el equipo debe aparecer en **Equipos**. Cambia la contraseña desde el menú y crea los demás usuarios en **Usuarios**.

---

## 7. Operación

### Respaldo de la base de datos

Toda la información está en un solo archivo, `inventario.db`. Para respaldarlo en caliente:

```bash
sudo apt install sqlite3
sudo -u inventario sqlite3 /var/lib/inventario/inventario.db ".backup '/var/backups/inventario-$(date +%F).db'"
```

Prográmalo en cron. **No copies el archivo con `cp` mientras el servidor escribe**: puedes obtener una copia corrupta. Para restaurar, detén el servicio, reemplaza el archivo y vuelve a iniciarlo.

Con Docker, detén el contenedor unos segundos para copiar el archivo:

```bash
cd /opt/inventario
docker compose stop
docker compose cp server:/data/inventario.db "./inventario-$(date +%F).db"
docker compose start
```

### Actualizar

- **Servidor:** compila, reemplaza `/usr/local/bin/inventario-server` y ejecuta `sudo systemctl restart inventario`. La base de datos se conserva.
- **Servidor en Docker:** haz antes un respaldo, espera a que termine el workflow `build` en GitHub y ejecuta esto. La base de datos se conserva:

  ```bash
  cd /opt/inventario
  docker compose pull
  docker compose up -d
  ```
- **Agentes:** reemplaza `inventario-agent.exe` en los equipos; la tarea programada sigue igual.

### Rotar el token

1. Cambia el token en `/etc/inventario.env` y reinicia el servidor. Con Docker, cámbialo en `.env` y ejecuta `docker compose up -d`.
2. Actualiza `agente.cmd` en todos los equipos. Hasta que lo hagas, esos equipos reciben `401` y no reportan.

El panel no usa el token: sus usuarios no se ven afectados.

### Dar de baja un equipo

Edítalo y pon el estado **Dado de baja**: así conserva su hoja de vida. Los usuarios tampoco se borran: se marcan como inactivos y ya no pueden entrar.

### Eliminar un equipo

Para registros duplicados o de prueba, un administrador puede abrir el equipo y pulsar **Eliminar**. Borra también su hoja de vida, sus tickets y el último reporte, y no se puede deshacer. Desinstala antes el agente de ese equipo: si sigue reportando, el equipo vuelve a aparecer.

### Olvidé la contraseña de admin

Otro administrador puede ponerle una nueva desde **Usuarios**. Si no queda ninguno, cambia el nombre de los administradores bloqueados y reinicia con `ADMIN_PASSWORD`: el servidor crea un `admin` nuevo cuando no hay ningún administrador activo. Todo lo demás se conserva.

```bash
sudo -u inventario sqlite3 /var/lib/inventario/inventario.db "UPDATE users SET username = username || '-bloqueado', active = 0 WHERE role = 'admin';"
sudo systemctl restart inventario
```

## 8. Solución de problemas

| Síntoma | Causa probable |
|---|---|
| El servidor no arranca: `falta INVENTARIO_TOKEN` | La variable no está definida (revisa `EnvironmentFile` o el `.cmd`) |
| El agente muestra `status code 401` | El token del agente no coincide con el del servidor |
| El agente muestra `status code 400` | El equipo no reportó nombre de equipo |
| El agente falla con un error de certificado | El certificado no es público o el reloj del equipo está desfasado (ver sección 5) |
| Temperatura `n/d` en Windows | La tarea no corre como SYSTEM o administrador, o el equipo no expone zonas térmicas ACPI (es común en laptops) |
| Temperatura `n/d` en una VM | Normal: las máquinas virtuales no exponen sensores |
| Un equipo no aparece | Ejecuta `schtasks /run /tn "Inventario Agente"` y revisa el historial de la tarea; prueba conexión con `curl https://inventario.tuempresa.com` |

## 9. Seguridad

- **Todos los agentes comparten un solo token.** Quien lo tenga puede enviar reportes falsos (no puede leer el inventario). Guárdalo solo en archivos con permisos restringidos, como en los ejemplos.
- **Sin HTTPS, el token viaja en texto plano.** Fuera de una LAN de confianza, usa siempre HTTPS (sección 5).
- **Contraseñas** guardadas con Argon2. Las sesiones duran 7 días y se guardan en `localStorage` del navegador: usa **Salir** en equipos compartidos.
- No hay límite de intentos de inicio de sesión: no expongas el panel a Internet sin HTTPS y contraseñas largas.
