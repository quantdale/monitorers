//! Read-only adapter & disk IOCTL catalog diagnostic; run on the Windows qualification host.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let catalog = sys_monitor_tauri::collector::enumerate_gpu_adapters()?;
    let mut software: Vec<_> = catalog.software_keys.into_iter().collect();
    software.sort();
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let empty_pdh = sys_monitor_tauri::state::PdhHandles {
        query: None,
        gpu_3d_counter: None,
        disk_active_counter: None,
        disk_read_counter: None,
        disk_write_counter: None,
        disk_response_counter: None,
    };
    let ioctl_disks = sys_monitor_tauri::collector::query_disk_info_ioctl(&disks, &empty_pdh);
    let mut disk_summary: Vec<_> = ioctl_disks
        .into_iter()
        .map(|(key, (model, kind))| {
            serde_json::json!({
                "key": key,
                "model": model,
                "kind": kind,
            })
        })
        .collect();
    disk_summary.sort_by(|a, b| a["key"].as_str().cmp(&b["key"].as_str()));
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "physical": catalog.captions,
            "software": software,
            "disks_ioctl": disk_summary,
        }))?
    );
    Ok(())
}
