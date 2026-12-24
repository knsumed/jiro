use super::*;
pub fn is_svg(_:&[u8])->bool{false}
pub fn info(_:&[u8])->Result<Info,Error>{Err(Error::Damaged)}
pub fn info_at(_:u32,_:u32)->Result<Info,Error>{Err(Error::Damaged)}
pub fn decode(_:&[u8],_:&Info,_:&mut [u8],_:&mut [Color])->Result<(),Error>{Ok(())}
