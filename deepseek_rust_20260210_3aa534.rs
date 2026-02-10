// ============================================================
// 🎯 CONTROLLED LOAD TESTER - SINGLE FILE RUST VERSION
// ============================================================
// ⚠️  DISCLAIMER: For testing YOUR OWN SERVERS only!
//     DO NOT use against others' servers!
// ============================================================

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::io::{self, Write};
use std::thread;
use std::collections::HashMap;
use std::sync::Mutex;

// ใช้ reqwest สำหรับ HTTP requests
use reqwest::Client;

// ใช้ rand สำหรับสุ่ม
use rand::Rng;

// ใช้ tokio สำหรับ async runtime
use tokio::time;
use tokio::task;

// ใช้ parking_lot สำหรับ lock ที่เร็วขึ้น
use parking_lot::Mutex as FastMutex;

// ============================================================
// ค่าคงที่
// ============================================================

const USER_AGENTS: &[&str] = &[
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
];

const ENDPOINTS: &[&str] = &[
    "/", "/index.html", "/api/v1/test", "/home", "/about"
];

// ============================================================
// โครงสร้างข้อมูลหลัก
// ============================================================

struct LoadTester {
    total_requests: Arc<AtomicU64>,
    total_bytes: Arc<AtomicU64>,
    active_connections: Arc<AtomicU64>,
    is_running: Arc<AtomicU64>,
    start_time: Arc<FastMutex<Option<Instant>>>,
    thread_stats: Arc<FastMutex<HashMap<usize, ThreadStats>>>,
    target_rps_per_thread: usize,
    max_threads: usize,
    url: String,
}

#[derive(Clone, Debug)]
struct ThreadStats {
    total_requests: u64,
    start_time: Instant,
    end_time: Option<Instant>,
}

// ============================================================
// การตั้งค่าและเริ่มต้น
// ============================================================

impl LoadTester {
    fn new(target_rps_per_thread: usize, max_threads: usize, url: String) -> Self {
        LoadTester {
            total_requests: Arc::new(AtomicU64::new(0)),
            total_bytes: Arc::new(AtomicU64::new(0)),
            active_connections: Arc::new(AtomicU64::new(0)),
            is_running: Arc::new(AtomicU64::new(0)),
            start_time: Arc::new(FastMutex::new(None)),
            thread_stats: Arc::new(FastMutex::new(HashMap::new())),
            target_rps_per_thread,
            max_threads,
            url,
        }
    }

    fn set_running(&self, running: bool) {
        self.is_running.store(running as u64, Ordering::Relaxed);
        if running {
            *self.start_time.lock() = Some(Instant::now());
        }
    }

    fn is_running(&self) -> bool {
        self.is_running.load(Ordering::Relaxed) == 1
    }

    async fn make_request(client: &Client, base_url: &str, thread_id: usize) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let mut rng = rand::thread_rng();
        
        // สุ่ม endpoint
        let endpoint = ENDPOINTS[rng.gen_range(0..ENDPOINTS.len())];
        let target_url = if base_url.ends_with('/') {
            format!("{}{}", base_url.trim_end_matches('/'), endpoint)
        } else {
            format!("{}{}", base_url, endpoint)
        };
        
        // สุ่ม User-Agent
        let user_agent = USER_AGENTS[rng.gen_range(0..USER_AGENTS.len())];
        
        // สร้าง headers
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::USER_AGENT,
            reqwest::header::HeaderValue::from_static(user_agent),
        );
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"),
        );
        headers.insert(
            reqwest::header::ACCEPT_LANGUAGE,
            reqwest::header::HeaderValue::from_static("en-US,en;q=0.5"),
        );
        headers.insert(
            reqwest::header::CONNECTION,
            reqwest::header::HeaderValue::from_static("keep-alive"),
        );
        
        // สุ่ม method (70% GET, 30% POST)
        if rng.gen_bool(0.3) {
            // POST request
            let data = serde_json::json!({
                "test": "data",
                "timestamp": chrono::Utc::now().timestamp_millis(),
                "thread_id": thread_id,
            });
            
            let response = client
                .post(&target_url)
                .headers(headers)
                .json(&data)
                .send()
                .await?;
            
            let _ = response.bytes().await?;
        } else {
            // GET request
            let response = client
                .get(&target_url)
                .headers(headers)
                .send()
                .await?;
            
            let _ = response.bytes().await?;
        }
        
        Ok(())
    }

    async fn worker(
        &self,
        thread_id: usize,
        duration_seconds: u64,
    ) {
        let start_time = Instant::now();
        let mut request_count: u64 = 0;
        
        // บันทึกเริ่ม thread
        {
            let mut stats = self.thread_stats.lock();
            stats.insert(thread_id, ThreadStats {
                total_requests: 0,
                start_time,
                end_time: None,
            });
        }
        
        // สร้าง HTTP client สำหรับ thread นี้
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(10)
            .tcp_keepalive(Some(Duration::from_secs(60)))
            .build()
            .unwrap_or_else(|_| Client::new());
        
        // เพิ่ม active connection
        self.active_connections.fetch_add(1, Ordering::Relaxed);
        
        while self.is_running() && start_time.elapsed().as_secs() < duration_seconds {
            let cycle_start = Instant::now();
            let mut requests_this_cycle = 0;
            
            // ทำ requests ให้ครบตาม RPS ที่กำหนด
            while requests_this_cycle < self.target_rps_per_thread && self.is_running() {
                match Self::make_request(&client, &self.url, thread_id).await {
                    Ok(_) => {
                        self.total_requests.fetch_add(1, Ordering::Relaxed);
                        request_count += 1;
                        requests_this_cycle += 1;
                        
                        // อัปเดตสถิติ thread
                        if let Some(mut entry) = self.thread_stats.lock().get_mut(&thread_id) {
                            entry.total_requests = request_count;
                        }
                    }
                    Err(_) => {
                        // ไม่ต้องแสดง error
                    }
                }
            }
            
            // Sleep เพื่อรักษา RPS
            let elapsed = cycle_start.elapsed();
            if elapsed < Duration::from_secs(1) {
                time::sleep(Duration::from_secs(1) - elapsed).await;
            }
        }
        
        // ลด active connection
        self.active_connections.fetch_sub(1, Ordering::Relaxed);
        
        // บันทึกสิ้นสุด thread
        if let Some(mut entry) = self.thread_stats.lock().get_mut(&thread_id) {
            entry.end_time = Some(Instant::now());
        }
    }

    fn show_stats(&self) {
        println!("\n{}", "=".repeat(80));
        println!("📊 CONTROLLED LOAD TESTER - REAL-TIME STATISTICS");
        println!("{}", "=".repeat(80));
        println!("🧵 Threads: {:,}", self.max_threads);
        println!("🎯 Target RPS/Thread: {}", self.target_rps_per_thread);
        println!("🎯 Total Target RPS: {:,}", self.max_threads * self.target_rps_per_thread);
        println!("{}", "=".repeat(80));
        
        let total_requests = self.total_requests.clone();
        let active_connections = self.active_connections.clone();
        let thread_stats = self.thread_stats.clone();
        let start_time = self.start_time.clone();
        let is_running = self.is_running.clone();
        
        // รัน thread แสดงสถิติ
        thread::spawn(move || {
            let mut last_requests = 0u64;
            let mut last_time = Instant::now();
            
            while is_running.load(Ordering::Relaxed) == 1 {
                let current_time = Instant::now();
                let elapsed = current_time.duration_since(last_time).as_secs_f64();
                
                if elapsed >= 0.1 {  // อัปเดตทุก 100ms
                    let current_requests = total_requests.load(Ordering::Relaxed);
                    
                    let requests_per_sec = if elapsed > 0.0 {
                        (current_requests - last_requests) as f64 / elapsed
                    } else {
                        0.0
                    };
                    
                    let active_threads = thread_stats.lock().len();
                    let running_time = if let Some(start) = *start_time.lock() {
                        current_time.duration_since(start).as_secs()
                    } else {
                        0
                    };
                    
                    // แสดงผล
                    let stats_line = format!(
                        "\r⚡ Current RPS: {:.0} | 📊 Total Requests: {:,} | ⏱️ Running Time: {}s | 🔗 Active Threads: {}",
                        requests_per_sec, current_requests, running_time, active_threads
                    );
                    
                    print!("{}", stats_line);
                    io::stdout().flush().unwrap();
                    
                    last_requests = current_requests;
                    last_time = current_time;
                }
                
                thread::sleep(Duration::from_millis(100));
            }
        });
    }

    async fn run_attack(&self, duration_seconds: u64) -> Result<(), Box<dyn std::error::Error>> {
        // ตั้งค่าเป็นกำลังรัน
        self.set_running(true);
        
        // แสดงสถิติ
        self.show_stats();
        
        println!("\n✅ Starting attack in 3 seconds...");
        time::sleep(Duration::from_secs(3)).await;
        
        // สร้างและรัน worker tasks
        let mut tasks = Vec::new();
        
        for i in 0..self.max_threads {
            let tester = Arc::new(self.clone());
            let task = task::spawn(async move {
                tester.worker(i, duration_seconds).await;
            });
            tasks.push(task);
        }
        
        // รอให้ครบเวลาหรือถูก interrupt
        let start = Instant::now();
        while start.elapsed().as_secs() < duration_seconds && self.is_running() {
            time::sleep(Duration::from_millis(100)).await;
        }
        
        // หยุดการทำงาน
        self.set_running(false);
        
        // รอให้ tasks ทุกตัวจบ
        for task in tasks {
            let _ = task.await;
        }
        
        time::sleep(Duration::from_secs(2)).await;  // รอให้ threads จบ
        
        Ok(())
    }

    fn print_summary(&self, threads: usize, rps_per_thread: usize, duration_minutes: u64) {
        let elapsed = if let Some(start) = *self.start_time.lock() {
            Instant::now().duration_since(start)
        } else {
            Duration::from_secs(0)
        };
        
        let total_requests = self.total_requests.load(Ordering::Relaxed);
        let avg_rps = if elapsed.as_secs() > 0 {
            total_requests as f64 / elapsed.as_secs_f64()
        } else {
            0.0
        };
        
        let target_rps = threads * rps_per_thread;
        let efficiency = if target_rps > 0 {
            (avg_rps / target_rps as f64) * 100.0
        } else {
            0.0
        };
        
        println!("\n{}", "=".repeat(80));
        println!("📊 TEST SUMMARY");
        println!("{}", "=".repeat(80));
        
        println!("⏱️  Total Time: {:.2f} seconds ({:.2f} minutes)", 
                elapsed.as_secs_f64(), elapsed.as_secs_f64() / 60.0);
        println!("📨 Total Requests: {:,}", total_requests);
        println!("⚡ Average RPS: {:.1f}", avg_rps);
        println!("🎯 Target RPS: {:,}", target_rps);
        println!("📈 Efficiency: {:.1f}%", efficiency);
        
        // วิเคราะห์ผล
        if efficiency >= 80.0 {
            println!("\n✅ RESULT: Server handling load well");
        } else if efficiency >= 50.0 {
            println!("\n⚠️  RESULT: Server under heavy load");
        } else if efficiency >= 20.0 {
            println!("\n🔥 RESULT: Server severely impacted");
        } else {
            println!("\n❌ RESULT: Server likely down or blocking requests");
        }
    }
}

impl Clone for LoadTester {
    fn clone(&self) -> Self {
        LoadTester {
            total_requests: Arc::clone(&self.total_requests),
            total_bytes: Arc::clone(&self.total_bytes),
            active_connections: Arc::clone(&self.active_connections),
            is_running: Arc::clone(&self.is_running),
            start_time: Arc::clone(&self.start_time),
            thread_stats: Arc::clone(&self.thread_stats),
            target_rps_per_thread: self.target_rps_per_thread,
            max_threads: self.max_threads,
            url: self.url.clone(),
        }
    }
}

// ============================================================
// ฟังก์ชันหลัก
// ============================================================

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", "=".repeat(80));
    println!("🎯 CONTROLLED LOAD TESTER - RUST VERSION");
    println!("{}", "=".repeat(80));
    println!("\n⚠️  DISCLAIMER: For testing YOUR OWN SERVERS only!");
    println!("    DO NOT use against others' servers!");
    println!("{}", "=".repeat(80));
    
    // ขอข้อมูลจากผู้ใช้
    let url = get_input("\n🎯 Enter YOUR OWN server URL (with http/https): ")?;
    
    if !url.starts_with("http://") && !url.starts_with("https://") {
        println!("❌ URL must start with http:// or https://");
        return Ok(());
    }
    
    // จำนวน threads
    let threads: usize = get_input_with_default(
        "🧵 Number of threads (1-1000, default 500): ",
        "500",
        1,
        1000,
    )?;
    
    // RPS ต่อ thread
    let rps_per_thread: usize = get_input_with_default(
        "⚡ RPS per thread (1-100, default 20): ",
        "20",
        1,
        100,
    )?;
    
    // ระยะเวลา
    let duration_minutes: u64 = get_input_with_default(
        "⏱️ Test duration in minutes (1-60, default 10): ",
        "10",
        1,
        60,
    )?;
    
    // แสดงการตั้งค่า
    println!("\n{}", "=".repeat(80));
    println!("📋 TEST CONFIGURATION:");
    println!("   Target: {}", url);
    println!("   Threads: {:,}", threads);
    println!("   RPS per Thread: {}", rps_per_thread);
    println!("   Total Target RPS: {:,}", threads * rps_per_thread);
    println!("   Duration: {} minutes", duration_minutes);
    println!("{}", "=".repeat(80));
    
    // ยืนยัน
    let confirm = get_input("⚠️  Confirm load test? (y/n): ")?;
    if confirm.to_lowercase() != "y" {
        println!("❌ Test cancelled");
        return Ok(());
    }
    
    // สร้าง tester
    let tester = LoadTester::new(rps_per_thread, threads, url);
    
    // รันการโจมตี
    let result = tester.run_attack(duration_minutes * 60).await;
    
    // แสดงสรุปผล
    tester.print_summary(threads, rps_per_thread, duration_minutes);
    
    result
}

// ============================================================
// Utilities
// ============================================================

fn get_input(prompt: &str) -> Result<String, Box<dyn std::error::Error>> {
    print!("{}", prompt);
    io::stdout().flush()?;
    
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    
    Ok(input.trim().to_string())
}

fn get_input_with_default<T>(
    prompt: &str,
    default: &str,
    min: T,
    max: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T: std::str::FromStr + std::cmp::PartialOrd + std::fmt::Display,
{
    print!("{}", prompt);
    io::stdout().flush()?;
    
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    
    let input = input.trim();
    let value: T = if input.is_empty() {
        default.parse().map_err(|_| "Invalid default value")?
    } else {
        input.parse().map_err(|_| "Invalid input")?
    };
    
    // Clamp ค่า
    if value < min {
        Ok(min)
    } else if value > max {
        Ok(max)
    } else {
        Ok(value)
    }
}

// ============================================================
// ฟังก์ชันสำหรับรันบน Google Colab
// ============================================================

#[cfg(feature = "colab")]
mod colab {
    use super::*;
    
    pub fn check_colab() -> bool {
        std::env::var("COLAB_GPU").is_ok()
    }
    
    pub async fn run_on_colab() -> Result<(), Box<dyn std::error::Error>> {
        println!("✅ Running in Google Colab");
        
        // ติดตั้ง Rust ถ้ายังไม่มี
        if !std::path::Path::new("/root/.cargo/bin/rustc").exists() {
            println!("📦 Installing Rust...");
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg("curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y")
                .status()?;
            
            if !status.success() {
                return Err("Failed to install Rust".into());
            }
            
            // Add to PATH
            std::env::set_var("PATH", format!("{}:{}", 
                std::env::var("PATH").unwrap_or_default(),
                "/root/.cargo/bin"));
        }
        
        // ติดตั้ง dependencies
        println!("📦 Installing dependencies...");
        let cargo_toml = r#"
[package]
name = "load_tester"
version = "0.1.0"
edition = "2021"

[dependencies]
tokio = { version = "1.0", features = ["full"] }
reqwest = { version = "0.11", features = ["json"] }
rand = "0.8"
parking_lot = "0.12"
serde_json = "1.0"
chrono = "0.4"
"#;
        
        std::fs::write("Cargo.toml", cargo_toml)?;
        
        Ok(())
    }
}

// ============================================================
// ถ้า compile feature colab
// ============================================================

#[cfg(feature = "colab")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if colab::check_colab() {
        colab::run_on_colab().await?;
    }
    
    super::main().await
}

// ============================================================
// สคริปต์สำหรับคอมไพล์และรัน
// ============================================================

/*
// สร้าง Cargo.toml สำหรับคอมไพล์:
cargo_toml = """
[package]
name = "load_tester"
version = "0.1.0"
edition = "2021"

[dependencies]
tokio = { version = "1.0", features = ["full"] }
reqwest = { version = "0.11", features = ["json"] }
rand = "0.8"
parking_lot = "0.12"
serde_json = "1.0"
chrono = "0.4"

[[bin]]
name = "load_tester"
path = "load_tester.rs"
"""

// วิธีใช้:
// 1. สร้างไฟล์ Cargo.toml ด้วยเนื้อหาข้างต้น
// 2. สร้างไฟล์ load_tester.rs ด้วยโค้ดนี้
// 3. รัน: cargo build --release
// 4. รัน: ./target/release/load_tester
*/