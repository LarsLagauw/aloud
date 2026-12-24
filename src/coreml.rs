//! A small safe layer over Core ML: load a model, give it named arrays, get

#![allow(deprecated)] // The block-based replacement for `dataPointer` gives the same pointer.
//! named arrays back.

use std::path::Path;

use half::f16;
use half::slice::HalfFloatSliceExt;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_core_ml::{
    MLComputeUnits, MLDictionaryFeatureProvider, MLFeatureProvider, MLFeatureValue, MLModel,
    MLModelConfiguration, MLMultiArray, MLMultiArrayDataType,
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSURL};

pub type Result<T> = std::result::Result<T, String>;

/// Where a model runs.
#[derive(Clone, Copy)]
pub enum Units {
    Cpu,
    NeuralEngine,
}

pub struct Array(Retained<MLMultiArray>);

impl Array {
    fn new(shape: &[usize], kind: MLMultiArrayDataType) -> Self {
        let shape: Vec<_> = shape.iter().map(|&n| NSNumber::new_usize(n)).collect();
        let shape = NSArray::from_retained_slice(&shape);
        let array = unsafe {
            MLMultiArray::initWithShape_dataType_error(MLMultiArray::alloc(), &shape, kind)
        };
        Self(array.expect("Core ML could not allocate an array"))
    }

    /// An array of floats, filled by `fill`, which starts from zeros.
    pub fn floats(shape: &[usize], fill: impl FnOnce(&mut [f32])) -> Self {
        let array = Self::new(shape, MLMultiArrayDataType::Float32);
        let len = shape.iter().product();
        // Safety: freshly made, contiguous, and exactly `len` floats long.
        let slice = unsafe {
            std::slice::from_raw_parts_mut(array.0.dataPointer().as_ptr().cast::<f32>(), len)
        };
        slice.fill(0.0);
        fill(slice);
        array
    }

    pub fn ints(shape: &[usize], values: &[i32]) -> Self {
        assert_eq!(shape.iter().product::<usize>(), values.len());
        let array = Self::new(shape, MLMultiArrayDataType::Int32);
        // Safety: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(
                values.as_ptr(),
                array.0.dataPointer().as_ptr().cast(),
                values.len(),
            );
        }
        array
    }

    pub fn shape(&self) -> Vec<usize> {
        unsafe { self.0.shape() }.iter().map(|n| n.as_usize()).collect()
    }

    /// Distance between neighbours on each axis. The Neural Engine pads its
    /// outputs, so this is not always what the shape suggests.
    pub fn strides(&self) -> Vec<usize> {
        unsafe { self.0.strides() }.iter().map(|n| n.as_usize()).collect()
    }

    /// Copies a run of neighbours on the last axis, starting at element `offset`.
    pub fn read(&self, offset: usize, into: &mut [f32]) {
        let strides = self.strides();
        assert_eq!(strides.last(), Some(&1), "the last axis is not contiguous");
        let end: usize = self.shape().iter().zip(&strides).map(|(n, s)| (n - 1) * s).sum::<usize>() + 1;
        assert!(offset + into.len() <= end, "read past the end of a Core ML array");
        // Safety: the range was checked against the array's extent just above.
        unsafe {
            let data = self.0.dataPointer().as_ptr();
            match self.0.dataType() {
                MLMultiArrayDataType::Float32 => {
                    let src = std::slice::from_raw_parts(data.cast::<f32>().add(offset), into.len());
                    into.copy_from_slice(src);
                }
                MLMultiArrayDataType::Float16 => {
                    let src = std::slice::from_raw_parts(data.cast::<f16>().add(offset), into.len());
                    src.convert_to_f32_slice(into);
                }
                MLMultiArrayDataType::Int32 => {
                    let src = std::slice::from_raw_parts(data.cast::<i32>().add(offset), into.len());
                    into.iter_mut().zip(src).for_each(|(d, s)| *d = *s as f32);
                }
                other => panic!("unexpected Core ML type {other:?}"),
            }
        }
    }

    /// Everything, in reading order, without the padding.
    pub fn to_vec(&self) -> Vec<f32> {
        let (shape, strides) = (self.shape(), self.strides());
        let row = *shape.last().unwrap();
        let rows: usize = shape[..shape.len() - 1].iter().product();
        let mut out = vec![0.0; rows * row];
        for (mut r, dst) in out.chunks_exact_mut(row).enumerate() {
            let mut offset = 0;
            for axis in (0..shape.len() - 1).rev() {
                offset += (r % shape[axis]) * strides[axis];
                r /= shape[axis];
            }
            self.read(offset, dst);
        }
        out
    }
}

pub struct Outputs(Retained<ProtocolObject<dyn MLFeatureProvider>>);

impl Outputs {
    pub fn get(&self, name: &str) -> Result<Array> {
        unsafe { self.0.featureValueForName(&NSString::from_str(name)) }
            .and_then(|v| unsafe { v.multiArrayValue() })
            .map(Array)
            .ok_or_else(|| format!("the model has no output called {name}"))
    }
}

pub struct Model(Retained<MLModel>);

impl Model {
    pub fn load(path: &Path, units: Units) -> Result<Self> {
        let fail = |e: Retained<objc2_foundation::NSError>| format!("{}: {}", path.display(), e.localizedDescription());
        let url = NSURL::from_file_path(path).ok_or("bad model path")?;
        unsafe {
            let config = MLModelConfiguration::new();
            config.setComputeUnits(match units {
                Units::Cpu => MLComputeUnits::CPUOnly,
                Units::NeuralEngine => MLComputeUnits::CPUAndNeuralEngine,
            });
            MLModel::modelWithContentsOfURL_configuration_error(&url, &config).map(Self).map_err(fail)
        }
    }

    pub fn predict(&self, inputs: &[(&str, &Array)]) -> Result<Outputs> {
        autoreleasepool(|_| {
            let names: Vec<_> = inputs.iter().map(|(n, _)| NSString::from_str(n)).collect();
            let names: Vec<&NSString> = names.iter().map(|n| &**n).collect();
            let values: Vec<_> = inputs
                .iter()
                .map(|(_, a)| unsafe { MLFeatureValue::featureValueWithMultiArray(&a.0) }.into())
                .collect();
            let dictionary = NSDictionary::from_retained_objects(&names, &values);
            unsafe {
                let provider = MLDictionaryFeatureProvider::initWithDictionary_error(
                    MLDictionaryFeatureProvider::alloc(),
                    &dictionary,
                )
                .map_err(|e| e.localizedDescription().to_string())?;
                self.0
                    .predictionFromFeatures_error(ProtocolObject::from_ref(&*provider))
                    .map(Outputs)
                    .map_err(|e| e.localizedDescription().to_string())
            }
        })
    }

    /// Shape of an input, from the model's own description.
    pub fn input_shape(&self, name: &str) -> Option<Vec<usize>> {
        unsafe {
            let inputs = self.0.modelDescription().inputDescriptionsByName();
            let constraint = inputs.objectForKey(&NSString::from_str(name))?.multiArrayConstraint()?;
            Some(constraint.shape().iter().map(|n| n.as_usize()).collect())
        }
    }
}

/// Turns a `.mlpackage` into the `.mlmodelc` that apps load.
#[allow(deprecated)]
pub fn compile(package: &Path, into: &Path) -> Result<()> {
    let url = NSURL::from_file_path(package).ok_or("bad model path")?;
    let made = unsafe { MLModel::compileModelAtURL_error(&url) }
        .map_err(|e| e.localizedDescription().to_string())?;
    let made = made.to_file_path().ok_or("no compiled model")?;
    let _ = std::fs::remove_dir_all(into);
    let copied = std::process::Command::new("/bin/cp").arg("-R").arg(&made).arg(into).status();
    let _ = std::fs::remove_dir_all(&made);
    match copied {
        Ok(status) if status.success() => Ok(()),
        _ => Err(format!("could not write {}", into.display())),
    }
}
