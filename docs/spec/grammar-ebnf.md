# Avocet 핵심 문법 명세서 (EBNF) 및 상세 코드 예시

Avocet의 문법은 **AI의 코드 생성·수정 정확도(AST 안정성)**와 **사람의 가독성**을 동시에 극대화하도록 설계되었습니다. 들여쓰기 대신 중괄호(`{}`)로 블록을 명확히 구분해 AI 패치 시 발생하는 공백 오류를 차단하고, 세미콜론은 생략하며, 함수 경계에만 타입을 명시하고 내부는 추론합니다.

---

## 1. Avocet 핵심 문법 명세서 (EBNF)

```ebnf
(* 1. 프로그램 및 최상위 선언 *)
Program        = { TopLevelDecl } ;
TopLevelDecl   = Attributes ( UseDecl | FnDecl | ExternFnDecl | StructDecl | ExternStructDecl | EnumDecl | TraitDecl | ImplDecl | ConstDecl | TestDecl ) ;

(* 선언 Attribute (RFC-0020). 문법은 모든 선언 앞에 Attribute를 받고,
   허용 대상과 인자는 명세의 "선언 Attribute" 표가 정한다. 그 밖의 대상은 E4022다. *)
Attributes     = { Attribute } ;
Attribute      = "@" IDENT [ "(" [ AttrArg { "," AttrArg } [ "," ] ] ")" ] ;
AttrArg        = IDENT ":" STRING_LIT ;   (* 보간 없는 문자열만 *)

UseDecl        = "use" Path [ "as" IDENT ]
 | "use" ( "c" | "py" ) STRING [ "as" IDENT ] ;  (* 외부 헤더/모듈 임포트 (RFC-0004) *)
ConstDecl      = [ "pub" ] "const" IDENT ":" Type "=" Expr ;
TestDecl       = "test" STRING_LIT Block ;

(* 2. 함수 및 계약(Contract) *)
FnDecl         = [ "pub" ] [ "async" ] "fn" IDENT [ GenericParams ]
                 "(" [ ParamList ] ")" [ "->" Type ]
                 { ContractClause }
                 Block ;
ExternFnDecl   = [ "pub" ] "extern" [ "async" ] "fn" IDENT [ GenericParams ]
                 "(" [ ParamList ] ")" [ "->" Type ]
                 { ContractClause } ; (* 본문 없는 최상위 선언 *)

ParamList      = Param { "," Param } [ "," ] ;
Param          = IDENT ":" [ "mut" ] Type [ "=" Expr ] ;
ContractClause = ( "requires" | "ensures" ) Expr ;

(* 3. 데이터 타입 및 인터페이스 *)
StructDecl     = [ "pub" ] "struct" IDENT [ GenericParams ]
                 "{" { Attributes StructField | InvariantClause } "}" ;
StructField    = [ "pub" ] IDENT ":" Type [ "=" Expr ] ;
InvariantClause= "invariant" Expr ;
ExternStructDecl = [ "pub" ] "extern" "struct" IDENT [ GenericParams ]
                 "{" { Attributes ExternField } "}" ;   (* 표준 라이브러리에서만 쓴다. 그 밖에는 E4036 *)
ExternField    = [ "pub" ] IDENT ":" Type ;

EnumDecl       = [ "pub" ] "enum" IDENT [ GenericParams ]
                 "{" { Attributes EnumVariant } "}" ;
EnumVariant    = IDENT [ "(" TypeList ")" | "{" { VariantField } "}" ] ;
VariantField   = IDENT ":" Type [ "=" Expr ] ;          (* 공개 범위는 enum을 따른다 *)

TraitDecl      = [ "pub" ] "trait" IDENT [ GenericParams ]
                 "{" { Attributes FnSignature } "}" ;
FnSignature    = [ "async" ] "fn" IDENT "(" [ ParamList ] ")" [ "->" Type ] { ContractClause } ;

ImplDecl       = "impl" [ GenericParams ] [ Path [ GenericArgs ] "for" ] Type
                 "{" { Attributes FnDecl } "}" ;

(* 4. 타입 시스템 *)
Type           = Path [ GenericArgs ]
 | "[" Type "]"                    (* 동적 슬라이스/리스트 *)
 | "{" Type ":" Type "}"           (* 딕셔너리/맵 *)
 | "(" [ Type "," [ TypeList [ "," ] ] ] ")"  (* 튜플: `()`, `(T,)`, `(A, B)` *)
 | "(" Type ")"                    (* 묶음: `(fn(i64) -> i64)?` *)
 | "fn" "(" [ TypeList ] ")" [ "->" Type ]
 | Type "?" ;                      (* Option<Type> 축약 문법. `T??`는 `(T?)?` *)

GenericParams  = "<" GenericParam { "," GenericParam } [ "," ] ">" ;
GenericParam   = IDENT [ ":" Path { "+" Path } ] ;
GenericArgs    = "<" Type { "," Type } ">" ;
TypeList       = Type { "," Type } ;

(* 5. 구문 (Statements) *)
Block          = "{" { Stmt } [ Expr ] "}" ;
Stmt           = LetStmt | ReturnStmt | WhileStmt | ForStmt | DeferStmt | ExprStmt ;

LetStmt        = "let" [ "mut" ] Pattern [ ":" Type ] "=" Expr ;   (* 반드시 매치되는 패턴만: 튜플·이름·`_`, 그 외 E4012 *)
ReturnStmt     = "return" [ Expr ] ;
WhileStmt      = "while" Expr Block ;
ForStmt        = "for" Pattern "in" Expr Block ;
DeferStmt      = "defer" ( Block | Expr ) ;
ExprStmt       = Expr [ AssignOp Expr ] ;
AssignOp       = "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "^=" | "|=" | "<<=" | ">>=" ;

(* 6. 표현식 (Expressions - 우선순위 낮은 순) *)
Expr           = IfExpr | MatchExpr | CoalesceExpr ;
IfExpr         = "if" Expr Block [ "else" ( IfExpr | Block ) ] ;
MatchExpr      = "match" Expr "{" { MatchArm } "}" ;
MatchArm       = Pattern [ "if" Expr ] "=>" ( Expr | Block ) ;

CoalesceExpr   = LogicOrExpr { "??" LogicOrExpr } ;     (* Option/Result 기본값 연산자 *)
LogicOrExpr    = LogicAndExpr { "or" LogicAndExpr } ;
LogicAndExpr   = EqualityExpr { "and" EqualityExpr } ;
EqualityExpr   = CompareExpr { ( "==" | "!=" ) CompareExpr } ;
CompareExpr    = BitOrExpr { ( "<" | "<=" | ">" | ">=" ) BitOrExpr } ;
BitOrExpr      = BitXorExpr { "|" BitXorExpr } ;
BitXorExpr     = BitAndExpr { "^" BitAndExpr } ;
BitAndExpr     = ShiftExpr { "&" ShiftExpr } ;
ShiftExpr      = RangeExpr { ( "<<" | ">>" ) RangeExpr } ;
RangeExpr      = AddExpr [ ".." AddExpr [ "by" AddExpr ] ] ; (* half-open integer range *)
AddExpr        = MulExpr { ( "+" | "-" ) MulExpr } ;
MulExpr        = UnaryExpr { ( "*" | "/" | "%" ) UnaryExpr } ;

UnaryExpr      = ( "not" | "-" | "~" | "await" ) UnaryExpr | TryExpr ;
TryExpr        = PostfixExpr [ "?" ] ;                  (* 에러/None 즉시 전파 *)
PostfixExpr    = PrimaryExpr { CallSuffix | InstSuffix | IndexSuffix | FieldSuffix } ;
CallSuffix     = [ GenericArgs ] "(" [ ArgList ] ")" ;   (* `text<Msg>("x")`: `<`가 이름에 붙을 때만 *)
ArgList        = Arg { "," Arg } [ "," ] ;
Arg            = [ IDENT ":" ] Expr ;                  (* 이름 붙인 인자는 `ffi.callback(f, user_data: N)`만 받는다 (Week 92) *)
InstSuffix     = GenericArgs ;                          (* `ident<i64>`: 제네릭 함수 값. `<`가 이름에 붙고 `>` 뒤에서 식이 끝날 때만 *)
IndexSuffix    = "[" Expr "]" ;
FieldSuffix    = "." ( IDENT | DIGIT { DIGIT } ) ;        (* 숫자는 튜플 원소. `t.0.1`은 `(t.0).1` *)

PrimaryExpr    = LITERAL | IDENT | Path | "(" Expr ")" | ListLit | MapLit
 | StructLit | LambdaExpr | OldExpr
 | FfiExpr | ReturnExpr ;
FfiExpr        = "ffi" Block ;                          (* C/Python 호출 경계: 인자 자동 Pinning *)
ReturnExpr     = "return" [ Expr ] ;                    (* 발산 식: `x ?? return none` *)
OldExpr        = "old" "(" Expr ")" ;                   (* ensures 계약 내 이전 상태 참조 *)
LambdaExpr     = "|" [ ParamList ] "|" ( Expr | Block ) ;
StructLit      = Path [ GenericArgs ] "{" [ FieldInit { [ "," ] FieldInit } [ "," ] ] "}" ;
FieldInit      = IDENT ":" Expr ;                       (* `Box<str> { value: "a" }` *)

(* 7. 패턴 및 어휘 요소 *)
Pattern        = "_" | LITERAL | IDENT | "(" PatternList ")"
 | Path [ "(" PatternList ")" ] ;
PatternList    = Pattern { "," Pattern } ;
Path           = IDENT { "." IDENT } ;
IDENT          = ( LETTER | "_" ) { LETTER | DIGIT | "_" } ;
LITERAL        = INT_LIT | FLOAT_LIT | STRING_LIT | "true" | "false" | "none" ;
STRING_LIT     = SINGLE_LINE_STRING | MULTILINE_STRING ;
MULTILINE_STRING = '"""' { MultilineStringItem } '"""' ;
```

렉서는 이어 쓴 `>`를 `>>`, `>=`, `>>=` 토큰으로 묶는다. `GenericArgs`를 닫는 자리에서는 첫 `>`만 닫는 괄호로 읽고 나머지를 다음 토큰으로 읽으므로 `Gen<Gen<i64>>`에 공백이 필요 없다. 식에서는 `<`가 이름에 붙어 있을 때만 타입 인자를 연다. `f(a < b, c > (d))`는 비교식 두 개를 넘기고, `f(a < b, c < d >> (e))`의 `>>`는 시프트다.

`MultilineStringItem`은 리터럴 문자, 기존 문자열 이스케이프, 보간을 포함한다. 보간 바깥의 첫 이스케이프되지 않은 삼중 큰따옴표가 리터럴을 닫는다. 구분자 사이의 들여쓰기와 LF·CRLF는 값에 포함한다. [문자열과 표준 출력](avocet-spec.ko.md#문자열과-표준-출력)

### 첫 줄 shebang

`.avo` 파일의 바이트 오프셋 0에서 `#!`로 시작하면 렉서는 첫 줄의 나머지를 LF·CRLF 또는 EOF까지 주석과 같이 건너뛴다. 줄 끝과 원본 바이트 위치는 이후 토큰과 진단에 반영한다. 앞에 공백 또는 UTF-8 BOM이 있거나 다음 줄 이후에 나온 `#!`에는 기존 어휘 규칙을 적용한다. 문자열과 기존 주석 내부에서는 각 구문의 어휘 규칙을 따른다.

shebang은 토큰을 만들지 않으므로 `Program` 생성 규칙은 그대로다. `avocet fmt`는 줄 내용을 보존하고 첫 위치에 둔다. Avocet 도구는 줄의 내용을 실행 명령이나 옵션으로 해석하지 않는다.

### 문서 주석 (제안)

문서 주석 문법과 선언 연결 규칙은 [RFC-0010](../rfcs/0010-document-comments.md)을 따른다. `///` 줄 주석과 `/** ... */` 블록 주석은 파서의 `Program` 생성 규칙에 포함되지 않는 렉서 메타데이터다. `avocet fmt`는 이 주석을 원문 그대로 보존하며 연결된 선언 바로 앞에 둔다. `avocet doc`은 공개 API의 문서 설명을 HTML과 `llms.txt`에 생성한다.

---

## 2. 기능별 상세 코드 예시

### 2.1. 변수, 상수, 타입 추론 및 값 의미론

모든 변수는 기본적으로 불변(`let`)이며, 변경이 필요할 때만 `mut`를 붙입니다. 암묵적 형변환을 금지해 정밀도 손실 버그를 차단합니다.

```avocet
const MAX_RETRY: u32 = 3

fn variables_demo() {
    // 지역 변수는 타입 자동 추론
    let name = "Avocet"
    let mut count = 0
    count += 1

    // 명시적 타입 지정 및 컬렉션 리터럴
    let scores: [f64] = [98.5, 87.0, 92.3]
    let config: {str: i32} = {"timeout": 30, "port": 8080}

    // Option<T> 축약 문법 (Type?) - Null이 존재하지 않음
    let nickname: str? = none
    let display = nickname ?? name // none이면 "Avocet" 반환

    // 암묵적 형변환 금지 (명시적 변환 함수 사용)
    let total: f64 = f64(count) + scores[0]
}
```

#### `let` vs `let mut` vs `const` 비교

| 비교 항목 | `let` | `let mut` | `const` |
| :--- | :--- | :--- | :--- |
| **값 결정 시점** | 런타임 (함수 결과 등 동적 값 가능) | 런타임 | **컴파일 타임** (고정된 상수 식만 가능) |
| **값 변경 여부** | 불가 (불변) | 가능 (가변) | 절대 불가 (`mut` 금지) |
| **타입 명시** | 생략 가능 (자동 추론) | 생략 가능 (자동 추론) | **필수 명시** |
| **선언 위치** | 함수·블록 내부 | 함수·블록 내부 | 최상위(전역) 및 블록 내부 |
| **메모리·RC 처리** | 스택/힙 할당 (Perceus RC 적용) | 스택/힙 할당 | 바이너리 정적 영역 인라인 (**RC 오버헤드 0**) |

```avocet
// const: 컴파일 타임에 확정되어야 하며 타입 명시 필수
const MAX_RETRY: u32 = 3
const TIMEOUT_MS: u32 = MAX_RETRY * 1000 // 상수 식 계산 가능

fn get_port_from_env() -> i64 {
    return 8080
}

fn connect(host: str) {
    // let: 실행 시점에 값이 정해지지만, 한 번 정해지면 재할당 불가
    let port = get_port_from_env()       // 타입 자동 추론
    // port = 9000                       // 컴파일 에러 (E2042: 불변 변수 수정 불가)

    // let mut: 실행 중 값이 바뀌어야 할 때만 명시
    let mut attempt = 0
    attempt += 1
}
```

### 2.2. 함수, 계약(Contract) 및 인라인 테스트

함수는 기본적으로 값 전달(Copy-on-Write 최적화)을 사용하며, 호출자의 원본을 수정할 때만 매개변수에 `mut`를 명시합니다. `requires`(사전 조건)와 `ensures`(사후 조건)는 Debug와 Release에서 실행 시 검사하며, 컴파일러는 검사한 조건을 최적화에 사용합니다.

```avocet
// 계약이 포함된 함수: AI가 구현할 때 의도를 명확히 제약
pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures  balance == old(balance) - amount
    ensures  result == balance
{
    balance -= amount
    return balance
}

// 파일 내 인라인 테스트: 별도 테스트 설정 없이 `avocet test`로 즉시 실행
test "출금 후 잔액 정확성 검증" {
    let mut my_balance = 10_000
    let remain = withdraw(my_balance, 3_500)
    assert remain == 6_500
    assert my_balance == 6_500
}
```

#### 외부 함수 선언

`extern fn`은 파일 최상위에 문서용 시그니처를 선언합니다. 비동기 시그니처는 `extern async fn` 순서로 쓰고, 함수 본문과 세미콜론은 생략합니다. `avocet doc`은 `pub`이 붙은 선언의 시그니처와 계약 내용을 출력합니다.

```avocet
pub extern async fn get_json<T: Deserialize>(url: str) -> Result<T, str>

pub extern fn first<T>(items: [T]) -> T
    requires items.len > 0
```

프로그램에 쓴 위 선언은 문서 메타데이터이며 호출 가능한 심볼이나 런타임 계약 검사를 생성하지 않습니다. 표준 라이브러리의 소스에서는 내장 구현에 연결됩니다. C·Python 함수의 가져오기 문법은 압축 명세서에서 확인할 수 있습니다. [외부 함수 선언과 FFI](avocet-spec.ko.md#외부-함수-선언)

### 2.3. 구조체, 불변식(Invariant), 열거형 및 트레이트

상속 계층(Java 스타일) 대신 **구조체 + 트레이트(조합)**를 사용합니다. 구조체 내부에 `invariant`를 선언하면, 해당 타입의 인스턴스가 생성·수정될 때마다 조건이 깨지지 않도록 보장합니다.

```avocet
pub struct Temperature {
    pub celsius: f64

    // 구조체 불변식: 절대영도 미만으로 생성/변경 불가
    invariant celsius >= -273.15
}

pub enum Unit {
    Celsius
    Fahrenheit
    Kelvin
}

pub trait Printable {
    fn format(self) -> str
}

impl Temperature {
    pub fn to(self, unit: Unit) -> f64 {
        return match unit {
            Unit.Celsius    => self.celsius
            Unit.Fahrenheit => self.celsius * 1.8 + 32.0
            Unit.Kelvin     => self.celsius + 273.15
        }
    }
}

impl Printable for Temperature {
    fn format(self) -> str {
        return "{self.celsius:.1} °C"
    }
}
```

### 2.4. 에러 처리 (예외 없는 안전한 전파)

`try-catch` 예외 대신 `Result<T, E>`와 `?` 연산자, 완전성 검사(Exhaustive Check)가 적용되는 `match`를 사용합니다. 모든 실패 경로가 함수 시그니처에 드러나므로 AI가 예외 처리를 누락할 수 없습니다.

```avocet
use std.fs
use std.json

pub enum ConfigError {
    NotFound(str)
    ParseFailed(str)
    InvalidPort(i64)
}

pub struct AppConfig {
    pub host: str
    pub port: i64
}

pub fn load_config(path: str) -> Result<AppConfig, ConfigError> {
    // 실패 시 에러를 변환하며 즉시 상위 호출자로 전파 (?)
    let raw = fs.read_text(path).map_err(|_| ConfigError.NotFound(path))?
    let cfg = json.decode<AppConfig>(raw).map_err(|e| ConfigError.ParseFailed(e.msg))?

    if cfg.port < 1 or cfg.port > 65535 {
        return Err(ConfigError.InvalidPort(cfg.port))
    }
    return Ok(cfg)
}

fn startup() {
    match load_config("config.json") {
        Ok(cfg)                        => println("서버 시작: {cfg.host}:{cfg.port}")
        Err(ConfigError.NotFound(p))   => println("설정 파일 없음: {p}")
        Err(ConfigError.ParseFailed(m)) => println("JSON 파싱 오류: {m}")
        Err(ConfigError.InvalidPort(n)) => println("잘못된 포트 번호: {n}")
    }
}
```

### 2.5. 비동기 및 구조적 동시성 (Structured Concurrency)

고아 스레드(Orphan Task)와 데이터 레이스를 막기 위해 `task.scope` 블록 내에서만 병렬 작업을 생성할 수 있습니다. 스코프가 종료되면 모든 하위 작업이 완료되거나 안전하게 취소됩니다.

```avocet
use std.http

pub struct UserProfile {
    pub name: str
}

pub struct OrderSummary {
    pub count: i64
}

pub struct Dashboard {
    pub profile: UserProfile
    pub orders: OrderSummary
}

pub async fn fetch_dashboard(base: str) -> Result<Dashboard, str> {
    // 구조적 동시성: 두 API 요청을 병렬 실행하고 모두 끝날 때까지 대기
    return await task.scope(|s| async {
        // 각 요청은 3초(3,000ms)가 지나면 취소된다
        let profile_task = s.spawn(|| task.timeout(3_000, || http.get_json<UserProfile>("{base}/profile")))
        let orders_task  = s.spawn(|| task.timeout(3_000, || http.get_json<OrderSummary>("{base}/orders")))

        // 실패하면 에러를 상위 호출자로 전파 (?)
        let profile = await profile_task?
        let orders  = await orders_task?

        return Ok(Dashboard { profile: profile, orders: orders })
    })
}
```

---

## 3. 종합 실전 예시 (리소스 정리 포함)

`defer` 구문, 계약, 비동기, 에러 처리를 결합한 실제 서비스 코드 형태입니다.

```avocet
use std.db

pub async fn register_user(pool: db.Pool, email: str, age: u8) -> Result<i64, str>
    requires age >= 14
{
    if not email.contains("@") { return Err("email must contain @") }
    let conn = await pool.acquire()?
    defer conn.release()

    let tx = await conn.begin()?
    let user_id = await tx.insert("users", {"email": email, "age": age})?
    let _ = await tx.commit()?

    return Ok(user_id)
}
```

[실행 가능한 예제](../../examples/recipes/14-register-user.avo) · [데이터베이스 API](../../stdlib/std/db.md)
