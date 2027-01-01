use rauthy_error::Error;
use std::str::FromStr;

#[derive(Debug, PartialEq, Eq)]
pub enum LogLevelAccess {
    Debug,
    Verbose,
    Basic,
    Modifying,
    Off,
}

impl FromStr for LogLevelAccess {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "debug" => Ok(Self::Debug),
            "verbose" => Ok(Self::Verbose),
            "basic" => Ok(Self::Basic),
            "modifying" => Ok(Self::Modifying),
            "off" => Ok(Self::Off),
            _ => Err(Error::bad_request("Cannot parse LogLevelAccess")),
        }
    }
}
