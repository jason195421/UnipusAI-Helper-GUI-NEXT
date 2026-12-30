//! 任务调度器：浏览器启动与登录、课程/单元遍历、任务处理状态机、断点续跑与工作台桥接。
//!
//! 模块：
//! - `catalog`：课程目录扫描（course_catalog.py）；
//! - `grading`：任务计分与状态识别（task_grading.py）；
//! - `workbench`：工作台控制器（workbench_controller.py）；
//! - `solver`：AISolver 批量/单任务状态机；
//! - `ucampus`：UCampusBot（登录、启动、restart）与 PopupWatcher；
//! - `tts`：语音合成引擎（edge / sapi）。

pub mod catalog;
pub mod catalog_driver;
pub mod grading;
pub mod recording;
pub mod solver;
pub mod speech;
pub mod tts;
pub mod ucampus;
pub mod workbench;
