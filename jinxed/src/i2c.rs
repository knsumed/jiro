//! I2C, on which most laptops since about 2015 have their touchpad, their
//! touch screen and now and then their keyboard: the controller
//! (`designware`) and what is spoken over it (`hid`).

pub mod designware;
pub mod hid;
