//! The handle-table verb.

use crate::schema::SHAPE;
use crate::verbs::verb_group;

verb_group! {
    "release": "Drop a shape handle from the table.", writes: false,
    args: [ SHAPE ],
    result: "{released: boolean}",
    handler: crate::geometry::release,
}
