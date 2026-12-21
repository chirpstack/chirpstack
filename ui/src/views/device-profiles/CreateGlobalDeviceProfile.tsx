import { Link, useNavigate } from "react-router";

import { Space, Breadcrumb, Card } from "antd";

import type {
  CreateDeviceProfileResponse,
  DeviceProfile,
} from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";
import { CreateDeviceProfileRequest } from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";

import DeviceProfileForm from "./DeviceProfileForm";
import { newDeviceProfile } from "./defaults";
import DeviceProfileStore from "../../stores/DeviceProfileStore";
import { useTitle } from "../helpers";
import PageHeader from "../../components/PageHeader";

function CreateGlobalDeviceProfile() {
  const navigate = useNavigate();
  useTitle("Network Server", "Device Profiles", "Global", "Add");

  const onFinish = (obj: DeviceProfile) => {
    // An empty tenant id creates a global device profile.
    obj.setTenantId("");

    const req = new CreateDeviceProfileRequest();
    req.setDeviceProfile(obj);

    DeviceProfileStore.create(req, (_resp: CreateDeviceProfileResponse) => {
      void navigate("/device-profiles/global");
    });
  };

  const deviceProfile = newDeviceProfile();

  return (
    <Space orientation="vertical" style={{ width: "100%" }} size="large">
      <PageHeader
        breadcrumbRender={() => (
          <Breadcrumb
            items={[
              { title: "Network Server" },
              { title: "Device Profiles" },
              { title: <Link to="/device-profiles/global">Global</Link> },
              { title: "Add" },
            ]}
          />
        )}
        title="Add global device profile"
      />
      <Card>
        <DeviceProfileForm initialValues={deviceProfile} onFinish={onFinish} />
      </Card>
    </Space>
  );
}

export default CreateGlobalDeviceProfile;
