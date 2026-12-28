use neutron_core::python::{PythonOutput, PythonScheduler, WorkerEvent};
use serde_json::Value;
use tauri::{State, ipc::Channel};

#[tauri::command]
pub fn python_attach(scheduler: State<'_, PythonScheduler>, channel: Channel<WorkerEvent>) {
    scheduler.attach(Box::new(move |event| {
        channel.send(event).map_err(|e| e.to_string())
    }));
}

#[tauri::command]
pub fn python_finish(scheduler: State<'_, PythonScheduler>, id: String, output: PythonOutput) {
    scheduler.finish(&id, output);
}

#[tauri::command]
pub async fn python_execute(
    scheduler: State<'_, PythonScheduler>,
    id: String,
    args: Value,
) -> Result<PythonOutput, String> {
    let _activity = neutron_core::power::Activity::begin();
    scheduler.execute_manual(id, args).await
}

#[tauri::command]
pub fn python_cancel(scheduler: State<'_, PythonScheduler>, id: String) {
    scheduler.cancel_manual(&id);
}
