"""Offline compilation of the checkout JSON expressions. No request or order is created."""
from pathlib import Path
import json
import subprocess
import sys
import tempfile

def build(source, data):
    if any(data.get(k) != v for k,v in dict(buyerReady=True,openOrder=False,cards=True,
           issuer='2900000310',tax=1,vat=None,amount=1000,direct=True,release=True,
           mode='live',scope='smoke',route='cloud_checks').items()) or 'vat' not in data:
        raise ValueError('Closed direct purchase prerequisites changed')
    decimal = source[source.index('pub(super) fn decimal('):].split('\n}',1)[0].replace('pub(super)','')+'\n}'
    receipt = source.split('async fn receipt(',1)[1].split('\n}',1)[0]
    item = receipt[receipt.index('let mut item = json!'):receipt.index('    if npd {')]
    envelope = receipt[receipt.index('Ok(json!'):].replace('Ok(json!', 'println!("{}",json!',1)
    # Only compile trusted local source. Runtime values arrive via stdin.
    rust = """use serde_json::{json,Value};
struct Product {title:String}
struct Config {kkt_taxation_system:i16}
struct Origin;
impl Origin {fn host_str(&self)->Option<&str>{Some("miropencart.ru")}}
struct Site {primary_origin:Origin}
struct State {config:Site}
"""+decimal+"""
fn main(){
 let d:Value=serde_json::from_reader(std::io::stdin()).unwrap();
 let product=Product{title:d["title"].as_str().unwrap().into()};
 let state=State{config:Site{primary_origin:Origin}};
 let fiscal_cfg=Config{kkt_taxation_system:d["tax"].as_i64().unwrap() as i16};
 let email="preview@example.invalid";
 let unit=d["amount"].as_i64().unwrap();
 let quantity=1;
 let total=unit;
 let vat_code=&d["vat"];
 """+item.replace('let mut item','let item')+envelope+';\n}'
    with tempfile.TemporaryDirectory() as tmp:
        path=Path(tmp)
        (path/'src').mkdir()
        (path/'src/main.rs').write_text(rust)
        (path/'Cargo.toml').write_text('[package]\nname="receipt-preview"\nversion="0.1.0"\nedition="2021"\n[dependencies]\nserde_json="=1.0.154"\n')
        output=subprocess.check_output(['cargo','run','--quiet','--offline'],cwd=tmp,input=json.dumps(data).encode())
    data['receipt']=json.loads(output)['cloudpayments']['customerReceipt']
    return data

if __name__=='__main__':
    print(json.dumps(build(Path(sys.argv[1]).read_text(),json.load(sys.stdin)),ensure_ascii=False))
