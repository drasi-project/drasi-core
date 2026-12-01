// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

mod pi;

#[cfg(test)]
mod tests;

pub use pi::Pi;

use super::unary_float::unary_float_function;

unary_float_function!(
    /// `cos(x)`: the cosine of an angle in radians.
    Cos,
    f64::cos
);
unary_float_function!(
    /// `sin(x)`: the sine of an angle in radians.
    Sin,
    f64::sin
);
unary_float_function!(
    /// `tan(x)`: the tangent of an angle in radians.
    Tan,
    f64::tan
);
unary_float_function!(
    /// `degrees(x)`: converts radians to degrees.
    Degrees,
    f64::to_degrees
);
unary_float_function!(
    /// `radians(x)`: converts degrees to radians.
    Radians,
    f64::to_radians
);
