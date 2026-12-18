# Inventario de equipos de cómputo

Un **agente** escrito en Rust se ejecuta en cada equipo y recolecta:
- sistema operativo,
- CPU,
- RAM,
- discos,
- temperatura,
- programas instalados.

El agente envía estos datos a un **servidor central**. El servidor también está escrito en Rust, guarda la información en SQLite y sirve un panel web.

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

El servidor guarda **el último reporte de cada equipo**, identificado por su nombre de equipo. No guarda historial.

---

## 1. Requisitos

- Rust 1.80 o superior, instalado con [rustup](https://rustup.rs).
- Un compilador de C. Lo necesita SQLite, que se compila junto con el servidor.
  - **Windows:** "Build Tools for Visual Studio" con la carga de trabajo *C++*.
  - **Linux:** `sudo apt install build-essential` en Debian/Ubuntu, o `sudo dnf groupinstall "Development Tools"` en RHEL/Fedora.

## 2. Compilar

```bash
cargo test --release      # pruebas
cargo build --release     # binarios en target/release/
```

Compila cada binario en el mismo sistema operativo donde va a correr:
- el agente de Windows, en Windows;
- el servidor y el agente de Linux, en Linux.

También se puede hacer compilación cruzada, pero no está documentada aquí.

## 3. Configuración

Todo se configura con variables de entorno.

| Variable | Dónde | Obligatoria | Descripción |
|---|---|---|---|
| `INVENTARIO_TOKEN` | servidor y agentes | sí | Secreto compartido. Los agentes lo envían al reportar y el panel lo pide al abrirse |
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

El agente se ejecuta una vez y termina. Se programa para que corra periódicamente.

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

En Linux, la lista de programas se obtiene de `dpkg` (Debian/Ubuntu) o de `rpm` (RHEL/Fedora). En macOS el agente no lista programas.

### Verificar

Al terminar, el agente imprime `inventario enviado`, o muestra el error y termina con código 1. Abre `https://inventario.tuempresa.com`, pega el token y el equipo debe aparecer en la lista.

---

## 7. Operación

### Respaldo de la base de datos

Toda la información está en un solo archivo, `inventario.db`. Para respaldarlo en caliente:

```bash
sudo apt install sqlite3
sudo -u inventario sqlite3 /var/lib/inventario/inventario.db ".backup '/var/backups/inventario-$(date +%F).db'"
```

Prográmalo en cron. **No copies el archivo con `cp` mientras el servidor escribe**: puedes obtener una copia corrupta. Para restaurar, detén el servicio, reemplaza el archivo y vuelve a iniciarlo.

### Actualizar

- **Servidor:** compila, reemplaza `/usr/local/bin/inventario-server` y ejecuta `sudo systemctl restart inventario`. La base de datos se conserva.
- **Agentes:** reemplaza `inventario-agent.exe` en los equipos; la tarea programada sigue igual.

### Rotar el token

1. Cambia el token en `/etc/inventario.env` y reinicia el servidor.
2. Actualiza `agente.cmd` en todos los equipos. Hasta que lo hagas, esos equipos reciben `401` y no reportan.
3. En el navegador, el panel vuelve a pedir el token por su cuenta cuando el guardado ya no sirve.

### Dar de baja un equipo

No hay botón para esto en el panel. Bórralo directamente en la base de datos:

```bash
sudo -u inventario sqlite3 /var/lib/inventario/inventario.db "DELETE FROM machines WHERE hostname='PC-VIEJA';"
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

- **Todos los agentes y el panel comparten un solo token.** Quien lo tenga puede leer todo el inventario y enviar reportes falsos. Guárdalo solo en archivos con permisos restringidos, como en los ejemplos.
- **Sin HTTPS, el token viaja en texto plano.** Fuera de una LAN de confianza, usa siempre HTTPS (sección 5).
- **El navegador guarda el token en `localStorage`.** No abras el panel en equipos compartidos.
