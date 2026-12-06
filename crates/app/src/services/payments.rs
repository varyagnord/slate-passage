use serde::Serialize;

/// Структура позиции фискального чека 54-ФЗ (ФФД 1.2) по агентской схеме
/// Передаёт тег 1222 (Признак агента) и теги 1224–1226 (Данные и ИНН продавца-поставщика)
#[derive(Debug, Clone, Serialize)]
pub struct AgencyFiscalLine {
    pub label: String,
    pub price_rub: f64,
    pub quantity: i32,
    pub amount_rub: f64,
    /// Тег 1222: 6 = Агент (ООО «АЛЬФА - ИТ», ИНН 2900000310)
    pub agent_sign: u8,
    pub purveyor_data: PurveyorData,
}

#[derive(Debug, Clone, Serialize)]
pub struct PurveyorData {
    /// Тег 1225: Наименование продавца модуля
    pub name: String,
    /// Тег 1171: Телефон продавца
    pub phone: String,
    /// Тег 1226: ИНН продавца (обязателен по 54-ФЗ, чтобы выручка не падала на агента)
    pub inn: String,
}

pub fn build_cloudpayments_receipt_json(
    buyer_email: &str,
    lines: Vec<AgencyFiscalLine>,
) -> serde_json::Value {
    serde_json::json!({
        "cloudPayments": {
            "customerReceipt": {
                "Items": lines,
                "taxationSystem": 1, // УСН Доходы / настраивается под СНО ООО «АЛЬФА - ИТ»
                "email": buyer_email,
                "isBso": false
            }
        }
    })
}
