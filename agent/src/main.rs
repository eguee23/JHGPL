// Agente: recolecta el inventario del equipo y lo envía al servidor.
// Uso: INVENTARIO_TOKEN=xxx inventario-agent http://servidor:8080
use serde_json::{json, Value};
use sysinfo::{Components, Disks, System};

fn collect() -> Value {
    let sys = System::new_all();
    let disks: Vec<Value> = Disks::new_with_refreshed_list()
        .iter()
        .map(|d| json!({
            "mount": d.mount_point().to_string_lossy(),
            "fs": d.file_system().to_string_lossy(),
            "total": d.total_space(),
            "free": d.available_space(),
        }))
        .collect();
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut temps: Vec<Value> = Components::new_with_refreshed_list()
        .iter()
        .map(|c| json!({ "label": c.label(), "celsius": c.temperature() }))
        .collect();
    #[cfg(windows)]
    temps.extend(wmi_temps());
    let [brand, model, serial] = hardware_id();
    json!({
        "hostname": System::host_name(),
        "os": System::long_os_version(),
        "kernel": System::kernel_version(),
        "brand": brand,
        "model": model,
        "serial": serial,
        "cpu": sys.cpus().first().map(|c| c.brand().to_string()),
        "cpu_cores": sys.cpus().len(),
        "ram_total": sys.total_memory(),
        "ram_used": sys.used_memory(),
        "disks": disks,
        "temperatures": temps,
        "programs": programs(),
        "security": security(),
    })
}

#[cfg(windows)]
fn programs() -> Vec<Value> {
    use winreg::{enums::*, RegKey};
    let roots = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];
    let mut out: Vec<(String, String)> = Vec::new();
    for (hive, path) in roots {
        let Ok(key) = RegKey::predef(hive).open_subkey(path) else { continue };
        for sub in key.enum_keys().flatten() {
            let Ok(k) = key.open_subkey(&sub) else { continue };
            let Ok(name) = k.get_value::<String, _>("DisplayName") else { continue };
            out.push((name, k.get_value("DisplayVersion").unwrap_or_default()));
        }
    }
    out.sort();
    out.dedup();
    out.into_iter().map(|(n, v)| json!({ "name": n, "version": v })).collect()
}

// Los fabricantes dejan textos de relleno cuando no graban el dato: se descartan.
fn clean(s: &str) -> Option<String> {
    let s = s.trim();
    let junk = ["", "0", "none", "default string", "to be filled by o.e.m.", "system serial number", "system manufacturer",
        "system product name", "not specified", "not applicable", "invalid", "123456789"];
    (!junk.contains(&s.to_lowercase().as_str())).then(|| s.to_string())
}

/// Marca, modelo y serial del equipo.
#[cfg(windows)]
fn hardware_id() -> [Option<String>; 3] {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command",
            "$c = Get-CimInstance Win32_ComputerSystem; $c.Manufacturer; $c.Model; (Get-CimInstance Win32_BIOS).SerialNumber"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut l = out.lines().map(clean);
    [l.next().flatten(), l.next().flatten(), l.next().flatten()]
}

// shortcut: en macOS no se leen (habría que usar ioreg), agregar si hay Macs en el inventario.
#[cfg(not(windows))]
fn hardware_id() -> [Option<String>; 3] {
    // product_serial solo lo puede leer root; el agente corre como root en cron
    ["sys_vendor", "product_name", "product_serial"]
        .map(|f| std::fs::read_to_string(format!("/sys/class/dmi/id/{f}")).ok().and_then(|s| clean(&s)))
}

// Estado de protección para el tablero. Cada dato que Windows no entregue simplemente no se envía.
// admins excluye la cuenta Administrador integrada (-500) y Admins. del dominio (-512).
#[cfg(windows)]
fn security() -> Value {
    let script = r#"$s = @{}
try { $m = Get-MpComputerStatus -ErrorAction Stop; $s.defender = [bool]$m.RealTimeProtectionEnabled; $s.tamper = [bool]$m.IsTamperProtected } catch {}
try { $s.cfa = (Get-MpPreference -ErrorAction Stop).EnableControlledFolderAccess -eq 1 } catch {}
try { $s.antivirus = @(Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntiVirusProduct -ErrorAction Stop | ForEach-Object { $_.displayName }) } catch {}
try { $s.admins = @(Get-LocalGroupMember -SID S-1-5-32-544 -ErrorAction Stop | Where-Object { $_.SID.Value -notmatch '-(500|512)$' } | ForEach-Object { $_.Name }) } catch {}
try { $s.last_update = (Get-HotFix -ErrorAction Stop | Where-Object InstalledOn | Sort-Object InstalledOn -Descending | Select-Object -First 1).InstalledOn.ToString('yyyy-MM-dd') } catch {}
$s | ConvertTo-Json -Compress"#;
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(Value::Null)
}

// shortcut: en Linux/macOS no se reporta el estado de seguridad, agregar si se necesita.
#[cfg(not(windows))]
fn security() -> Value {
    Value::Null
}

// sysinfo no lee temperaturas en Windows; WMI (MSAcpi_ThermalZoneTemperature) sí, pero requiere administrador/SYSTEM.
// shortcut: solo zonas térmicas ACPI (no núcleos de CPU por separado), usar LibreHardwareMonitor si se necesita más detalle.
#[cfg(windows)]
fn wmi_temps() -> Vec<Value> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command",
            "Get-CimInstance -Namespace root/wmi -ClassName MSAcpi_ThermalZoneTemperature | ForEach-Object { $_.InstanceName + \"`t\" + $_.CurrentTemperature }"])
        .output();
    match out {
        Ok(o) if o.status.success() => parse_wmi_temps(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(), // sin permisos o el equipo no expone zonas térmicas
    }
}

// WMI entrega décimas de Kelvin.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_wmi_temps(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(name, t)| Some((name, t.trim().parse::<f64>().ok()?)))
        .map(|(name, dk)| json!({ "label": name.trim(), "celsius": ((dk / 10.0 - 273.15) * 10.0).round() / 10.0 }))
        .collect()
}

#[cfg(not(windows))]
fn programs() -> Vec<Value> {
    // shortcut: solo dpkg (Debian/Ubuntu) y rpm (RHEL/Fedora); macOS sin lista, agregar si hace falta.
    let run = |cmd: &str, args: &[&str]| std::process::Command::new(cmd).args(args).output().ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let text = run("dpkg-query", &["-W", "-f=${Package}\t${Version}\n"])
        .or_else(|| run("rpm", &["-qa", "--qf", "%{NAME}\t%{VERSION}\n"]))
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(n, v)| json!({ "name": n, "version": v }))
        .collect()
}

fn main() {
    let url = std::env::args().nth(1).expect("uso: inventario-agent http://servidor:8080");
    let token = std::env::var("INVENTARIO_TOKEN").expect("falta INVENTARIO_TOKEN");
    let report = collect();
    match ureq::post(&format!("{}/api/report", url.trim_end_matches('/')))
        .set("x-token", &token)
        .send_json(report)
    {
        Ok(_) => println!("inventario enviado"),
        Err(e) => {
            eprintln!("error enviando inventario: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_wmi_kelvin() {
        let r = super::parse_wmi_temps("ACPI\\ThermalZone\\TZ00_0\t3132\r\nbasura\nX\tno-num\n");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0]["label"], "ACPI\\ThermalZone\\TZ00_0");
        assert_eq!(r[0]["celsius"], 40.1); // 313.2 K - 273.15

    }

    #[test]
    fn cleans_placeholders() {
        assert_eq!(super::clean(" Dell Inc. \r"), Some("Dell Inc.".into()));
        assert_eq!(super::clean("To Be Filled By O.E.M."), None);
        assert_eq!(super::clean("Default string"), None);
        assert_eq!(super::clean(""), None);
    }

    #[test]
    fn collects_basics() {
        let r = super::collect();
        assert!(r["hostname"].is_string());
        assert!(r["ram_total"].as_u64().unwrap() > 0);
        assert!(!r["disks"].as_array().unwrap().is_empty());
        assert!(!r["programs"].as_array().unwrap().is_empty());
        #[cfg(windows)]
        assert!(r["security"]["defender"].is_boolean(), "security: {}", r["security"]);
    }
}
