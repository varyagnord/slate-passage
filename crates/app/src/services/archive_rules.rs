pub fn install_json(lower: &str) -> bool {
    lower == "install.json" || lower.ends_with("/install.json")
}
pub fn install_xml(lower: &str) -> bool {
    lower == "install.xml" || lower.ends_with("/install.xml")
}
