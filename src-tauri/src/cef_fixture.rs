//! Graphical integration runner. Compiled only into a debug fixture, with a
//! temporary profile and mock keychain. No test command is available via IPC.
use crate::{browser_cef, browser_manage};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};
use tauri::{WebviewUrl, WebviewWindowBuilder};
pub fn run() {
    // Chromium starts a shutdown watchdog on exit. Keep disk-image detach
    // and recursive cleanup in the harness, completely outside its lifetime.
    if let Some(scratch) = std::env::var_os("BODHI_FIXTURE_SCRATCH") {
        return desktop(scratch.into());
    }
    // Retain scratch on failure or panic. Never recursively delete a mounted image.
    let scratch = tempfile::Builder::new()
        .prefix("cef-qa-")
        .tempdir()
        .unwrap()
        .keep()
        .canonicalize()
        .unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(std::env::args_os().skip(1))
        .env("BODHI_FIXTURE_SCRATCH", &scratch)
        .status()
        .unwrap();
    cleanup(&scratch, result.success());
    std::process::exit(result.code().unwrap_or(1));
}

fn desktop(scratch: std::path::PathBuf) {
    let root = if std::env::var_os("CEF_TEST_DRIVER").is_some() {
        crate::bamboo_profile::Profile::open(&scratch)
            .unwrap()
            .state_dir
    } else {
        scratch.clone()
    };
    let mut test = Command::new("node");
    test.env_remove("BODHI_FIXTURE_SCRATCH")
        .env("CEF_TEST_DATA", &scratch);
    test.arg(
        std::env::args_os()
            .nth(1)
            .expect("Absolute path to smoke script"),
    )
    .args(std::env::args_os().skip(2));
    tauri::Builder::default()
    .append_invoke_initialization_script(crate::managed_backend_initialization(crate::web_service_port()))
    .plugin(browser_cef::plugin())
    .setup(move |app|{
        let driver=std::env::var_os("CEF_TEST_DRIVER").map(std::fs::read_to_string).transpose()?;
        let window=WebviewWindowBuilder::new(app,"main",WebviewUrl::External("about:blank".parse()?))
            .title("Bodhi CEF integration test").inner_size(1450.,850.).build()?;
        browser_cef::install(app,&root)?;
        if let Some(dir)=std::env::var_os("CEF_TEST_EXTENSION"){
            assert!(browser_manage::fixture_install(&browser_cef::root().unwrap(),dir.as_ref()));
        }
        browser_cef::fixture_command(&mut test);
        let h=app.handle().clone();
        std::thread::spawn(move||{
            let mut child=test.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            for line in BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok){
                let Some(request)=line.strip_prefix("fixture:") else{eprintln!("{line}");continue};
                let data:Value=serde_json::from_str(request).unwrap();
                let id=data["id"].as_str().unwrap_or_default();
                let ok=match data["op"].as_str(){
                    Some("open")=>{
                        window.navigate(crate::ready_frontend_url(true,crate::web_service_port(),None,None).unwrap()).is_ok()
                    }
                    Some("drive")=>{
                        let init=format!("window.__testSessionId={};window.__testReport={};{}",data["session"],data["report"],driver.as_ref().unwrap());
                        window.eval(init).is_ok()
                    }
                    Some("cookies")=>tauri::async_runtime::block_on(async{
                        let url=browser_cef::page_url(&window,id).await.unwrap();
                        let path=root.join("mock.json");
                        std::fs::write(&path,br#"[{"name":"test","value":"synthetic","domain":"127.0.0.1","httpOnly":true}]"#).unwrap();
                        let batch=browser_manage::fixture_read(&path,&url).unwrap();
                        browser_cef::set_cookies(&window,id,&url,batch).await.is_ok()
                    }),
                    Some("click")=>{
                        extern "C"{fn bodhi_fixture_click(id:*const std::ffi::c_char)->bool;}
                        let id=std::ffi::CString::new(id).unwrap();
                        let (send,recv)=std::sync::mpsc::channel();
                        window.run_on_main_thread(move||{let _=send.send(unsafe{bodhi_fixture_click(id.as_ptr())});}).unwrap();
                        recv.recv().unwrap_or(false)
                    }
                    _=>false,
                };
                writeln!(child.stdin.as_mut().unwrap(),"{ok}").unwrap();
            }
            let result=child.wait();
            eprintln!("CEF test child {result:?}");
            h.exit(if result.is_ok_and(|s|s.success()){0}else{1});
        });
        Ok(())
    }).build(crate::desktop_context()).unwrap()
    .run(move |_,event|if matches!(event,tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit){
        browser_cef::stop();
    });
}

fn cleanup(scratch: &std::path::Path, done: bool) {
    use std::os::unix::fs::MetadataExt;
    let mount = scratch.join("browser-storage-v1/mounted");
    if mount.exists() && mount.metadata().unwrap().dev() != scratch.metadata().unwrap().dev() {
        let status = Command::new("/usr/bin/hdiutil")
            .arg("detach")
            .arg(&mount)
            .status()
            .unwrap();
        if !status.success() {
            eprintln!("Retaining mounted test data at {}", scratch.display());
            std::process::exit(1);
        }
        assert!(
            !mount.exists() || mount.metadata().unwrap().dev() == scratch.metadata().unwrap().dev()
        );
    }
    if done {
        let _ = std::fs::remove_dir_all(scratch);
    }
}
