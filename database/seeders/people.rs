use laravel::model::create;
use laravel::time::Timestamp;

use super::{Demo, mins};
use crate::models::User;

/// One member of the cast. `joined` and `last` are days ago (sign-up, last
/// sign-in); `ua` and `ip` are the browser they signed up with.
pub(super) struct Person {
    pub key: &'static str,
    pub name: &'static str,
    pub email: &'static str,
    pub locale: &'static str,
    pub joined: i64,
    pub last: i64,
    pub ua: &'static str,
    pub ip: &'static str,
    /// Signed in once, onboarding not finished (D2).
    pub pending: bool,
    /// An admin changed the address; not confirmed yet (I6).
    pub unverified: bool,
}

#[allow(clippy::too_many_arguments)]
const fn person(
    key: &'static str,
    name: &'static str,
    email: &'static str,
    locale: &'static str,
    joined: i64,
    last: i64,
    ua: &'static str,
    ip: &'static str,
) -> Person {
    Person {
        key,
        name,
        email,
        locale,
        joined,
        last,
        ua,
        ip,
        pending: false,
        unverified: false,
    }
}

impl Person {
    const fn pending(mut self) -> Self {
        self.pending = true;
        self
    }

    const fn unverified(mut self) -> Self {
        self.unverified = true;
        self
    }
}

// User agents of the demo devices (browser + OS read by `devices::parse_user_agent`).
pub(super) const UA_CHROME_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub(super) const UA_SAFARI_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Safari/605.1.15";
pub(super) const UA_SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1";
pub(super) const UA_CHROME_WINDOWS: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub(super) const UA_EDGE_WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0";
pub(super) const UA_FIREFOX_LINUX: &str =
    "Mozilla/5.0 (X11; Ubuntu; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";
pub(super) const UA_CHROME_ANDROID: &str = "Mozilla/5.0 (Linux; Android 14; SM-A546E) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36";
pub(super) const UA_SAMSUNG: &str = "Mozilla/5.0 (Linux; Android 14; SAMSUNG SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0.0.0 Mobile Safari/537.36";
pub(super) const UA_ADMIN: &str = UA_CHROME_MAC;
pub(super) const IP_ADMIN: &str = "198.51.100.10";

/// Everyone; the team stories in `teams.rs` give them their place. IPs come
/// from the documentation ranges (RFC 5737).
pub(super) const CAST: &[Person] = &[
    // Acme Inc — Pro monthly, renewal invoice open.
    person(
        "demo",
        "Demo",
        "demo@saas.test",
        "en",
        88,
        0,
        UA_CHROME_MAC,
        "203.0.113.10",
    ),
    person(
        "budi",
        "Budi Santoso",
        "budi@saas.test",
        "id",
        85,
        1,
        UA_CHROME_WINDOWS,
        "203.0.113.21",
    ),
    person(
        "citra",
        "Citra Lestari",
        "citra@saas.test",
        "id",
        84,
        2,
        UA_SAFARI_IPHONE,
        "203.0.113.22",
    ),
    person(
        "dimas",
        "Dimas Pratama",
        "dimas@saas.test",
        "id",
        80,
        6,
        UA_CHROME_ANDROID,
        "203.0.113.23",
    ),
    person(
        "eko",
        "Eko Wahyudi",
        "eko@saas.test",
        "id",
        78,
        46,
        UA_EDGE_WINDOWS,
        "203.0.113.24",
    ),
    // Globex Corp — Business yearly with a scheduled downgrade; seats full.
    person(
        "hana",
        "Hana Kusuma",
        "hana@saas.test",
        "id",
        75,
        0,
        UA_SAFARI_MAC,
        "198.51.100.31",
    ),
    person(
        "ivan",
        "Ivan Gunawan",
        "ivan@saas.test",
        "en",
        74,
        3,
        UA_FIREFOX_LINUX,
        "198.51.100.32",
    ),
    person(
        "joko",
        "Joko Susilo",
        "joko@saas.test",
        "id",
        70,
        10,
        UA_CHROME_WINDOWS,
        "198.51.100.33",
    ),
    person(
        "kiki",
        "Kiki Amelia",
        "kiki@saas.test",
        "id",
        69,
        5,
        UA_SAMSUNG,
        "198.51.100.34",
    ),
    person(
        "lina",
        "Lina Marlina",
        "lina@saas.test",
        "en",
        60,
        20,
        UA_CHROME_MAC,
        "198.51.100.35",
    ),
    person(
        "mira",
        "Mira Anggraini",
        "mira@saas.test",
        "id",
        58,
        8,
        UA_SAFARI_IPHONE,
        "198.51.100.36",
    ),
    // Initech — trial ending soon.
    person(
        "nina",
        "Nina Hartono",
        "nina@saas.test",
        "en",
        20,
        1,
        UA_CHROME_MAC,
        "192.0.2.41",
    ),
    person(
        "oscar",
        "Oscar Siregar",
        "oscar@saas.test",
        "en",
        18,
        4,
        UA_CHROME_WINDOWS,
        "192.0.2.42",
    ),
    person(
        "fajar",
        "Fajar Nugroho",
        "fajar@saas.test",
        "id",
        17,
        12,
        UA_CHROME_ANDROID,
        "192.0.2.43",
    ),
    person(
        "putri",
        "Putri Ayu",
        "putri@saas.test",
        "id",
        10,
        2,
        UA_SAFARI_IPHONE,
        "192.0.2.44",
    ),
    // Umbrella Labs — renewal late, in grace.
    person(
        "rudi",
        "Rudi Hermawan",
        "rudi@saas.test",
        "id",
        65,
        1,
        UA_EDGE_WINDOWS,
        "192.0.2.51",
    ),
    person(
        "yusuf",
        "Yusuf Maulana",
        "yusuf@saas.test",
        "id",
        50,
        21,
        UA_CHROME_ANDROID,
        "192.0.2.52",
    ),
    person(
        "zaki",
        "Zaki Firmansyah",
        "zaki@saas.test",
        "id",
        48,
        9,
        UA_CHROME_WINDOWS,
        "192.0.2.53",
    ),
    // Stark Studio — legacy plan ended.
    person(
        "sinta",
        "Sinta Dewi",
        "sinta@saas.test",
        "en",
        55,
        15,
        UA_SAFARI_MAC,
        "192.0.2.61",
    ),
    person(
        "teguh",
        "Teguh Prasetyo",
        "teguh@saas.test",
        "id",
        54,
        33,
        UA_CHROME_WINDOWS,
        "192.0.2.62",
    ),
    // Wayne Enterprises — renewal stopped (cancel at period end).
    person(
        "tono",
        "Tono Wijaya",
        "tono@saas.test",
        "id",
        45,
        3,
        UA_CHROME_MAC,
        "203.0.113.71",
    ),
    person(
        "umar",
        "Umar Hakim",
        "umar@saas.test",
        "id",
        44,
        7,
        UA_FIREFOX_LINUX,
        "203.0.113.72",
    ),
    person(
        "vera",
        "Vera Natalia",
        "vera@saas.test",
        "en",
        43,
        11,
        UA_SAFARI_IPHONE,
        "203.0.113.73",
    ),
    // Gilang: deleted his first team, then started Gilang Studio.
    person(
        "gilang",
        "Gilang Ramadhan",
        "gilang@saas.test",
        "id",
        40,
        2,
        UA_CHROME_ANDROID,
        "198.51.100.81",
    ),
    person(
        "wulan",
        "Wulan Sari",
        "wulan@saas.test",
        "id",
        38,
        25,
        UA_CHROME_WINDOWS,
        "198.51.100.82",
    ),
    person(
        "xena",
        "Xenia Putri",
        "xenia@saas.test",
        "id",
        28,
        6,
        UA_SAMSUNG,
        "198.51.100.83",
    ),
    // Free teams without billing history.
    person(
        "agus",
        "Agus Salim",
        "agus@saas.test",
        "id",
        72,
        14,
        UA_CHROME_WINDOWS,
        "203.0.113.101",
    ),
    person(
        "bella",
        "Bella Safitri",
        "bella@saas.test",
        "id",
        71,
        19,
        UA_SAFARI_IPHONE,
        "203.0.113.102",
    ),
    person(
        "cahyo",
        "Cahyo Kurniawan",
        "cahyo@saas.test",
        "id",
        66,
        64,
        UA_EDGE_WINDOWS,
        "203.0.113.103",
    )
    .unverified(),
    person(
        "dewi",
        "Dewi Lestari",
        "dewi@saas.test",
        "id",
        62,
        4,
        UA_CHROME_MAC,
        "203.0.113.104",
    ),
    person(
        "edo",
        "Edo Saputra",
        "edo@saas.test",
        "id",
        61,
        52,
        UA_CHROME_ANDROID,
        "203.0.113.105",
    ),
    person(
        "fitri",
        "Fitri Handayani",
        "fitri@saas.test",
        "id",
        35,
        1,
        UA_SAFARI_IPHONE,
        "203.0.113.106",
    ),
    person(
        "galih",
        "Galih Permana",
        "galih@saas.test",
        "id",
        33,
        13,
        UA_FIREFOX_LINUX,
        "203.0.113.107",
    ),
    person(
        "hesti",
        "Hesti Wulandari",
        "hesti@saas.test",
        "en",
        30,
        2,
        UA_CHROME_MAC,
        "203.0.113.108",
    ),
    person(
        "irfan",
        "Irfan Hakim",
        "irfan@saas.test",
        "id",
        26,
        26,
        UA_CHROME_WINDOWS,
        "203.0.113.109",
    )
    .unverified(),
    person(
        "jessica",
        "Jessica Tanoto",
        "jessica@saas.test",
        "en",
        22,
        0,
        UA_SAFARI_MAC,
        "203.0.113.110",
    ),
    person(
        "kevin",
        "Kevin Sanjaya",
        "kevin@saas.test",
        "id",
        14,
        3,
        UA_CHROME_ANDROID,
        "203.0.113.111",
    ),
    person(
        "rina",
        "Rina Melati",
        "rina@saas.test",
        "id",
        32,
        9,
        UA_CHROME_WINDOWS,
        "203.0.113.112",
    ),
    // No team: inactive since long ago, and two recent sign-ups.
    person(
        "lukman",
        "Lukman Hakim",
        "lukman@saas.test",
        "id",
        86,
        83,
        UA_CHROME_WINDOWS,
        "192.0.2.121",
    ),
    person(
        "maya",
        "Maya Puspita",
        "maya@saas.test",
        "en",
        7,
        7,
        UA_SAFARI_IPHONE,
        "192.0.2.122",
    ),
    person("fresh", "", "fresh@saas.test", "en", 0, 0, UA_CHROME_MAC, "192.0.2.123").pending(),
];

/// The cast member named `key`.
pub(super) fn cast(key: &str) -> &'static Person {
    CAST.iter()
        .find(|person| person.key == key)
        .unwrap_or_else(|| panic!("no cast member {key}"))
}

impl Demo {
    /// Dates every sign-up and last sign-in, and creates each account at its
    /// sign-up as it stands after onboarding (D2); team membership comes
    /// from the stories.
    pub(super) fn plan_people(&mut self) {
        for person in CAST {
            let (hour, minute) = (8 + self.roll(10), self.roll(60));
            let joined = self.ago(person.joined, hour, minute);
            let (hour, minute) = (7 + self.roll(12), self.roll(60));
            let mut last = self.ago(person.last, hour, minute);
            if person.last == 0 {
                last = self.now - mins(20 + self.roll(120));
            }
            if last < joined {
                last = joined + mins(2);
            }
            self.joined.insert(person.key, joined);
            self.last_seen.insert(person.key, last);
            self.at(joined, move |d| Box::pin(d.sign_up(person, joined, last)));
        }
    }

    async fn sign_up(&mut self, person: &Person, joined: Timestamp, last: Timestamp) -> laravel::Result<()> {
        let user = create!(User {
            name: person.name,
            email: person.email,
            locale: person.locale,
            last_login_at: last,
            email_verified_at: (!person.unverified).then_some(joined),
            terms_accepted_at: (!person.pending).then_some(joined + mins(3)),
            created_at: joined,
            updated_at: joined,
        })
        .await?;
        self.users.insert(person.key, user.id);
        Ok(())
    }
}
