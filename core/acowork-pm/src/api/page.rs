//! PM 的列表分页 = 平台统一信封（`acowork_core::list_page`）。
//!
//! 只做转出，不再自己定义一份：doc / gateway 的列表用的是同一个类型，
//! "所有列表统一行为"因此是一个类型，而不是三份长得一样的 struct。

pub use acowork_core::list_page::*;
